//! Xvfb virtual display + window manager — the headful-on-a-virtual-display
//! foundation (Linux only; macOS/Windows use the native window server).

use super::discover::{find_in_path, find_xvfb};
use super::*;

/// A virtual X display managed by Xvfb. Killed + cleaned up on Drop.
/// Linux-only: macOS and Windows have native window servers.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub struct VirtualDisplay {
    child: Child,
    /// Window manager on the virtual display, when available: real window
    /// decorations (`outerWidth > innerWidth`, coherent outer/inner geometry)
    /// and a real desktop feel. 4.6.0 removed the JS geometry masks entirely:
    /// the native values are reported as-is (xfwm4 re-publishes the full
    /// screen as the work area on a panel-less display — measured 2026-10-14
    /// — and that is exactly what stock Chromium reports there too). Absent
    /// when no WM binary is installed: the outerWidth fallback mask then
    /// covers the window-chrome tell.
    wm: Option<Child>,
    display_num: u16,
    /// Per-session Xauthority file (0600, O_EXCL). Xvfb runs with
    /// `-auth <file>` instead of `-ac`: with access control disabled, any
    /// local co-user could connect to `/tmp/.X11-unix/X<n>` (or its abstract
    /// twin, which carries no permission bits at all) and read every
    /// rendered page / inject XTEST input into the live browser.
    auth_file: std::path::PathBuf,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl VirtualDisplay {
    /// Start an Xvfb virtual display on a free display number.
    ///
    /// Race-free display selection: an atomic claim file
    /// (`/tmp/.blade-x<n>-claim`, O_EXCL create) marks the
    /// display as OURS before Xvfb even spawns. Timing-based
    /// verification ("is Xvfb still alive after 200ms") was
    /// not enough — a losing Xvfb can take >200ms to exit,
    /// letting two bladebros share one display; when the
    /// owner exits, the survivor's Chrome loses its display
    /// and dies (observed live: SIGTERM on session A killed
    /// session B's Chrome via a shared Xvfb).
    ///
    /// SECURITY: the display is cookie-authorized (`-auth`, never `-ac`)
    /// and ready only when the socket is served by the child we spawned —
    /// connect-success alone would accept a co-user's pre-placed listener
    /// in the world-writable `/tmp/.X11-unix` (see `xvfb_socket_owned_by`).
    pub(super) fn start() -> Result<Self> {
        let xvfb_path = find_xvfb().ok_or_else(|| BladeError::Other("Xvfb not found".into()))?;
        Self::start_with_path(&xvfb_path)
    }

    /// Lightweight availability check (does not spawn Xvfb).
    pub(super) fn available() -> bool {
        find_xvfb().is_some()
    }

    fn start_with_path(xvfb_path: &str) -> Result<Self> {
        let mut last_err = String::new();
        for _attempt in 0..3 {
            let Some(display_num) = claim_display_num() else {
                last_err = "no free display claim".into();
                break;
            };
            // SECURITY: authorize the display with a fresh per-session
            // MIT-MAGIC-COOKIE-1 instead of `-ac`. `-ac` disabled ALL
            // access control: on a multi-user host any local user could
            // attach to the display and capture/inject at will. The cookie
            // file is 0600 and O_EXCL-created under an unpredictable name;
            // only children of this process (handed XAUTHORITY below) can
            // open the display.
            let Some(auth_file) = write_xvfb_auth_file(display_num) else {
                release_display_claim(display_num);
                last_err = "cannot write Xauthority file".into();
                continue;
            };
            let auth_arg = auth_file.to_string_lossy().into_owned();
            let mut xvfb = Command::new(xvfb_path);
            xvfb.args([
                &format!(":{display_num}"),
                "-screen",
                "0",
                &format!("{XVFB_SCREEN_WIDTH}x{XVFB_SCREEN_HEIGHT}x24"),
                // Xvfb compiles VFB_DEFAULT_DPI = 100, which under an X11
                // window manager (xfwm4/GTK) causes Chromium Ozone-X11 to
                // derive devicePixelRatio = 1.046875 (67/64) and shrink CSS
                // screen.width to 1835 while --window-size=1920,1080 opens a
                // 1912px inner viewport (tripping inner-within-screen). Pin
                // standard desktop 96 DPI so CSS pixels match display pixels.
                "-dpi",
                "96",
                "-auth",
                &auth_arg, // cookie-only access control (never -ac)
                "-nolisten",
                "tcp",
            ])
            // Out of the terminal's job: a background group reading it stops.
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            // Out of bladebro's process group, so a Ctrl-C to the foreground
            // job leaves the display up while the browser closes and flushes
            // (it died with bladebro's group, and Chrome lost its display
            // mid-close). Killed by the kernel when bladebro dies, so a
            // SIGKILL that runs no Drop still takes it down, and Chrome
            // exits on losing its display.
            let mut child = match crate::platform::spawn_tied_to_process(xvfb) {
                Ok(c) => c,
                Err(e) => {
                    release_display_claim(display_num);
                    let _ = std::fs::remove_file(&auth_file);
                    last_err = format!("spawn: {e}");
                    continue;
                }
            };
            // Readiness: the X socket accepts connections as soon as the
            // server is up (tens of ms), but connect-success on a
            // predictable path in the world-writable /tmp/.X11-unix proves
            // only that SOMETHING listens — a co-user's pre-placed socket
            // satisfies it just as well as our child (whose own bind
            // failure is invisible: stdio → /dev/null). Require the peer
            // credentials of the connected listener to be the child we
            // spawned, on BOTH the pathname and abstract sockets (Chrome
            // tries the abstract name first), and check survival on a
            // 25ms cadence. Deadline expiry is a FAILURE, never readiness.
            let ready_deadline = std::time::Instant::now() + Duration::from_millis(500);
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        last_err = format!("Xvfb :{display_num} exited ({status})");
                        eprintln!("[bladebro] Xvfb :{display_num} died ({status}), retrying");
                        release_display_claim(display_num);
                        let _ = std::fs::remove_file(&auth_file);
                        break;
                    }
                    Ok(None) => {
                        if xvfb_socket_owned_by(child.id(), display_num) {
                            let wm = spawn_session_chrome(display_num, &auth_file);
                            eprintln!("[bladebro] Xvfb virtual display on :{display_num}");
                            return Ok(Self {
                                child,
                                wm,
                                display_num,
                                auth_file,
                            });
                        }
                        if std::time::Instant::now() >= ready_deadline {
                            last_err = format!(
                                "Xvfb :{display_num} never served a socket owned by our process within 500ms"
                            );
                            let _ = child.kill();
                            let _ = child.wait();
                            release_display_claim(display_num);
                            let _ = std::fs::remove_file(&auth_file);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        release_display_claim(display_num);
                        let _ = std::fs::remove_file(&auth_file);
                        last_err = format!("poll: {e}");
                        break;
                    }
                }
            }
        }
        Err(BladeError::Other(format!(
            "Xvfb failed after 3 attempts: {last_err}"
        )))
    }

    fn display_env(&self) -> String {
        format!(":{}", self.display_num)
    }
}

/// The window manager the virtual display starts, when it is installed. One
/// lookup shared by the lane and by `doctor`, so the diagnostic cannot pass a
/// machine the lane would silently degrade on: with Xvfb but no WM the screen
/// carries no decorations (`outerWidth == innerWidth`, `availHeight ==
/// height`) — an Xvfb signature only the audit otherwise notices.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn window_manager() -> Option<String> {
    for path in ["/usr/bin/xfwm4", "/usr/local/bin/xfwm4"] {
        if std::path::Path::new(path).exists() {
            return Some(path.to_string());
        }
    }
    find_in_path("xfwm4")
}

/// Start a window manager on the virtual display. An X screen with no WM has
/// no work area at all: `screen.availHeight` equals `screen.height`,
/// `outerWidth` equals `innerWidth` and windows carry no decorations — an
/// Xvfb signature that would otherwise have to be masked in JS (and every JS
/// mask is a patched function a lie engine can inspect). With a WM the
/// decorations are real and the geometry is coherent (outer > inner, a real
/// frame extent). The best-effort `_NET_WORKAREA` declaration below survives
/// only on WMs that do not recompute it: xfwm4 re-publishes the full screen
/// on a panel-less display (measured 2026-10-14 — the live lane reads
/// `0,0,1920,1080`), and 4.6.0 removed the JS availHeight shell, so the
/// native, honest value is what pages see (the same value stock Chromium
/// reports on this display). No panel process is spawned: xfce4-panel is a
/// per-user singleton ("There is already a running instance") so a second
/// lane cannot get a strut from it.
/// Degrades silently when the tools are missing.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn spawn_session_chrome(display_num: u16, xauth: &std::path::Path) -> Option<Child> {
    let mut wm = window_manager().and_then(|path| {
        let mut cmd = Command::new(path);
        cmd.args(["--compositor=off", "--replace"])
            .env("DISPLAY", format!(":{display_num}"))
            .env("XAUTHORITY", xauth)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("XDG_SESSION_TYPE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Same lifetime as Xvfb: survives the job's Ctrl-C, dies with bladebro.
        crate::platform::spawn_tied_to_process(cmd).ok()
    });
    // Declare the taskbar after the WM owns the root and verify the read-back.
    // xfwm4 may still re-publish the full-screen area later (measured: it does
    // — see the fn docs), so this is a best-effort declaration, never a
    // contract the JS layer hides.
    if let Some(ref mut child) = wm {
        // Wait for the WM to own the root (`_NET_SUPPORTING_WM_CHECK`, polled
        // tightly up to 3s), breaking immediately if the WM exited early.
        let mut wm_alive = true;
        for _ in 0..60 {
            if matches!(child.try_wait(), Ok(Some(_))) {
                wm_alive = false;
                break;
            }
            if wm_ready(display_num, xauth) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if wm_alive {
            let _ = set_work_area(display_num, xauth);
        }
    }
    wm
}

/// True once a window manager owns the root window (`_NET_SUPPORTING_WM_CHECK`
/// resolves to a window). True when `xprop` is unavailable — `set_work_area`'s
/// own read-back is then the fallback instrument, as before.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn wm_ready(display_num: u16, xauth: &std::path::Path) -> bool {
    match Command::new("xprop")
        .args(["-root", "-notype", "_NET_SUPPORTING_WM_CHECK"])
        .env("DISPLAY", format!(":{display_num}"))
        .env("XAUTHORITY", xauth)
        .output()
    {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            let s = s.trim();
            !s.is_empty() && !s.contains("no such atom")
        }
        Err(_) => true,
    }
}

/// Declare a 40px bottom taskbar on `_NET_WORKAREA` (x, y, w, h per desktop)
/// via `xprop -set`. Returns true once the property reads back with the
/// expected height, or when `xprop` is unavailable (the JS mask's own
/// self-correcting guard is then the fallback — never spin without an
/// instrument).
#[cfg(any(target_os = "linux", target_os = "android"))]
fn set_work_area(display_num: u16, xauth: &std::path::Path) -> bool {
    let disp = format!(":{display_num}");
    let want = XVFB_SCREEN_HEIGHT - 40;
    let value = format!("0, 0, {XVFB_SCREEN_WIDTH}, {want}");
    let set = Command::new("xprop")
        .args([
            "-display",
            &disp,
            "-root",
            "-f",
            "_NET_WORKAREA",
            "32c",
            "-set",
            "_NET_WORKAREA",
            &value,
        ])
        .env("XAUTHORITY", xauth)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !matches!(set, Ok(s) if s.success()) {
        return true;
    }
    let out = Command::new("xprop")
        .args(["-display", &disp, "-root", "-notype", "_NET_WORKAREA"])
        .env("XAUTHORITY", xauth)
        .output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            let nums: Vec<u64> = s
                .split(|c: char| !c.is_ascii_digit())
                .filter_map(|t| t.parse().ok())
                .collect();
            nums.len() >= 4 && nums.chunks(4).any(|c| c.len() == 4 && c[3] == want)
        }
        Err(_) => true,
    }
}

/// True when the display's X sockets are served by the process `child_pid`:
/// the pathname socket `/tmp/.X11-unix/X<n>` must report OUR child via
/// SO_PEERCRED, and the abstract twin (`\0/tmp/.X11-unix/X<n>`, which Chrome
/// tries FIRST) must either be absent or served by our child too. This is
/// the ownership proof the readiness gate needs: ANY listener in the
/// world-writable /tmp/.X11-unix makes a bare connect() succeed.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn xvfb_socket_owned_by(child_pid: u32, display_num: u16) -> bool {
    let path_owned =
        std::os::unix::net::UnixStream::connect(format!("/tmp/.X11-unix/X{display_num}"))
            .ok()
            .and_then(|s| socket_peer_pid(&s))
            .is_some_and(|peer| peer == child_pid);
    if !path_owned {
        return false;
    }
    let abs_name = format!("\0/tmp/.X11-unix/X{display_num}");
    match connect_abstract(abs_name.as_bytes()) {
        Ok(s) => socket_peer_pid(&s).is_some_and(|peer| peer == child_pid),
        Err(_) => true, // no abstract listener — the pathname socket is the only channel
    }
}

/// Peer pid of a connected AF_UNIX stream (SO_PEERCRED): for a client, the
/// credentials of the process that created the listening socket — the only
/// trustworthy answer to "is this display ours?" in a world-writable
/// directory.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn socket_peer_pid(sock: &std::os::unix::net::UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut creds = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut creds as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if rc == 0 {
        Some(creds.pid as u32)
    } else {
        None
    }
}

/// Connect to a Linux abstract-namespace unix socket by name (the leading
/// NUL selects the abstract namespace, which has no filesystem permission
/// checks). std's `UnixStream::connect` needs a real path, so this builds
/// the sockaddr directly.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn connect_abstract(name: &[u8]) -> std::io::Result<std::os::unix::net::UnixStream> {
    use std::os::fd::FromRawFd;
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut addr: libc::sockaddr_un = std::mem::zeroed();
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        let cap = addr.sun_path.len();
        if name.len() > cap {
            libc::close(fd);
            return Err(std::io::Error::other("abstract socket name too long"));
        }
        for (i, b) in name.iter().enumerate() {
            addr.sun_path[i] = *b as libc::c_char;
        }
        let len = (std::mem::size_of::<libc::sa_family_t>() + name.len()) as libc::socklen_t;
        if libc::connect(
            fd,
            &addr as *const libc::sockaddr_un as *const libc::sockaddr,
            len,
        ) != 0
        {
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            return Err(err);
        }
        Ok(std::os::unix::net::UnixStream::from_raw_fd(fd))
    }
}

/// Write a per-display Xauthority file holding a fresh MIT-MAGIC-COOKIE-1
/// (16 bytes from /dev/urandom): 0600, O_EXCL, unpredictable name — the
/// same scheme xvfb-run uses. Xvfb is started with `-auth <file>` so only
/// processes of this uid (handed the cookie via XAUTHORITY) can open the
/// display; a local co-user connecting to the unix or abstract socket is
/// rejected by the X server's access control.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn write_xvfb_auth_file(display_num: u16) -> Option<std::path::PathBuf> {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let mut cookie = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut cookie))
        .ok()?;
    let mut host_buf = [0 as libc::c_char; 256];
    let host = match unsafe { libc::gethostname(host_buf.as_mut_ptr(), host_buf.len()) } {
        0 => {
            #[cfg_attr(target_os = "android", allow(clippy::unnecessary_cast))]
            let bytes: Vec<u8> = host_buf
                .iter()
                .take_while(|c| **c != 0)
                .map(|c| *c as u8)
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        _ => "localhost".into(),
    };
    let disp = display_num.to_string();
    let name = b"MIT-MAGIC-COOKIE-1";
    // Xauthority record: 2-byte big-endian family, then (2-byte big-endian
    // length + bytes) for address, display number, auth name, auth data.
    // FamilyLocal + this host + "<n>" matches what xvfb-run's `xauth add`
    // stores and what libX11/libxcb (clients) and the X server look up.
    let mut rec = Vec::with_capacity(48 + host.len() + disp.len());
    rec.extend_from_slice(&256u16.to_be_bytes()); // FamilyLocal
    rec.extend_from_slice(&(host.len() as u16).to_be_bytes());
    rec.extend_from_slice(host.as_bytes());
    rec.extend_from_slice(&(disp.len() as u16).to_be_bytes());
    rec.extend_from_slice(disp.as_bytes());
    rec.extend_from_slice(&(name.len() as u16).to_be_bytes());
    rec.extend_from_slice(name);
    rec.extend_from_slice(&(cookie.len() as u16).to_be_bytes());
    rec.extend_from_slice(&cookie);
    // Unpredictable name (pid + clock) — a fixed name in /tmp would let a
    // co-user pre-create it and (best case) only DoS every launch.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::path::PathBuf::from(format!(
        "/tmp/.blade-x{display_num}-xauth-{}-{nanos}",
        std::process::id()
    ));
    let mut f = std::fs::OpenOptions::new()
        .create_new(true) // O_EXCL — no pre-placement, no clobbering
        .write(true)
        .mode(0o600) // the cookie is readable by this uid only
        .open(&path)
        .ok()?;
    f.write_all(&rec).ok()?;
    Some(path)
}

/// The virtual display's geometry (one source for the Xvfb args and the
/// work-area check).
#[cfg(any(target_os = "linux", target_os = "android"))]
const XVFB_SCREEN_WIDTH: u64 = 1920;
#[cfg(any(target_os = "linux", target_os = "android"))]
const XVFB_SCREEN_HEIGHT: u64 = 1080;

/// Atomically claim a free display number via O_EXCL file
/// creation. Returns None when 99..200 are all claimed.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn claim_display_num() -> Option<u16> {
    for n in 99..200 {
        // Skip displays with a live foreign X server lock.
        if std::path::Path::new(&format!("/tmp/.X{n}-lock")).exists() {
            continue;
        }
        let claim = format!("/tmp/.blade-x{n}-claim");
        // Reclaim stale/corrupt claim files whose owner died or whose content
        // is unreadable and >60s old, so displays 99..200 never leak permanently.
        if let Ok(meta) = std::fs::symlink_metadata(&claim) {
            let stale = match std::fs::read_to_string(&claim)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                Some(pid) => !crate::platform::process_alive(pid),
                None => meta
                    .modified()
                    .ok()
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(60)),
            };
            if stale {
                let _ = std::fs::remove_file(&claim);
            }
        }
        if std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&claim)
            .and_then(|mut f| {
                use std::io::Write;
                write!(f, "{}", std::process::id())
            })
            .is_ok()
        {
            return Some(n);
        }
    }
    None
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn release_display_claim(display_num: u16) {
    let _ = std::fs::remove_file(format!("/tmp/.blade-x{display_num}-claim"));
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(mut w) = self.wm.take() {
            let _ = w.kill();
            let _ = w.wait();
        }
        // Clean up the lock file + X11 socket + our claim + our Xauthority cookie.
        let lock = format!("/tmp/.X{}-lock", self.display_num);
        let sock = format!("/tmp/.X11-unix/X{}", self.display_num);
        let _ = std::fs::remove_file(lock);
        let _ = std::fs::remove_file(sock);
        let _ = std::fs::remove_file(&self.auth_file);
        release_display_claim(self.display_num);
    }
}

/// Point a Chrome child command at the Xvfb display and pin it
/// to X11. On Wayland sessions, Chrome would otherwise inherit
/// WAYLAND_DISPLAY and open on the user's real screen.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn apply_xvfb_env(cmd: &mut Command, xvfb: &VirtualDisplay) {
    cmd.env("DISPLAY", xvfb.display_env());
    // The display is cookie-authorized (`-auth`, never `-ac`): Chrome
    // presents the same MIT-MAGIC-COOKIE-1 to attach; without this it
    // would be rejected by our own access control.
    cmd.env("XAUTHORITY", &xvfb.auth_file);
    cmd.env_remove("WAYLAND_DISPLAY");
    cmd.env_remove("XDG_SESSION_TYPE");
    // The --ozone-platform=x11 pin itself lives in `launch_args` (both
    // transports build from that single source).
}

#[cfg(all(test, target_os = "linux"))]
mod readiness_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn a_live_process_without_a_display_socket_is_not_ready() {
        let dir = std::env::temp_dir().join(format!("blade-xvfb-ready-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-xvfb");
        let pids = dir.join("pids");
        // A shell fake records its pid within a few ms. The old python3 fake
        // could take longer than the 500ms readiness deadline to start on a
        // loaded machine; that attempt was killed before writing its pid,
        // and the count assert below failed (2 of 3). `exec` keeps the
        // recorded pid the process start_with_path spawns and reaps.
        let pids_path = pids.to_str().unwrap();
        assert!(
            !pids_path.contains('\''),
            "temp path must be shell-quotable"
        );
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho $$ >> '{pids_path}'\nexec sleep 60\n"),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let result = VirtualDisplay::start_with_path(script.to_str().unwrap());
        let recorded = std::fs::read_to_string(&pids).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(result.is_err(), "process survival is not display readiness");
        let pids: Vec<u32> = recorded.lines().map(|s| s.parse().unwrap()).collect();
        assert_eq!(
            pids.len(),
            3,
            "all bounded attempts reached the fake server"
        );
        assert!(
            pids.iter().all(|pid| !crate::platform::process_alive(*pid)),
            "timed-out servers must be reaped"
        );
        // The per-session Xauthority files must not outlive the attempts.
        let mine = format!("xauth-{}- ", std::process::id()).replace(' ', "");
        let leftovers: Vec<_> = std::fs::read_dir("/tmp")
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with(".blade-x") && n.contains(&mine)
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "auth files must be cleaned on failure"
        );
    }

    #[test]
    fn auth_file_is_private_and_well_formed() {
        let path = write_xvfb_auth_file(199).expect("auth file");
        let meta = std::fs::metadata(&path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..2], &256u16.to_be_bytes(), "FamilyLocal");
        let mut o = 2usize;
        let mut rd = || -> Vec<u8> {
            let l = u16::from_be_bytes([bytes[o], bytes[o + 1]]) as usize;
            o += 2;
            let s = bytes[o..o + l].to_vec();
            o += l;
            s
        };
        let addr = rd();
        let disp = rd();
        let name = rd();
        let data = rd();
        assert!(!addr.is_empty(), "local hostname");
        assert_eq!(disp, b"199".to_vec());
        assert_eq!(name, b"MIT-MAGIC-COOKIE-1".to_vec());
        assert_eq!(data.len(), 16);
        assert_eq!(o, bytes.len(), "no trailing bytes");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn peer_credentials_match_the_listening_process() {
        let dir = std::env::temp_dir().join(format!("blade-peer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("s");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let client = std::os::unix::net::UnixStream::connect(&sock).unwrap();
        assert_eq!(socket_peer_pid(&client), Some(std::process::id()));
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xvfb_command_pins_96_dpi_and_cookie_auth() {
        let dir = std::env::temp_dir().join(format!("blade-xvfb-argv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-xvfb");
        let argv = dir.join("argv");
        let argv_path = argv.to_str().unwrap();
        assert!(!argv_path.contains('\''));
        std::fs::write(
            &script,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{argv_path}'\nexit 1\n"),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = VirtualDisplay::start_with_path(script.to_str().unwrap());
        let recorded: Vec<String> = std::fs::read_to_string(&argv)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            recorded.windows(2).any(|w| w == ["-dpi", "96"]),
            "Xvfb must pin 96 DPI for 1:1 CSS screen geometry, got {recorded:?}"
        );
        assert!(
            !recorded.iter().any(|a| a == "-ac"),
            "Xvfb must never disable Xauthority access control"
        );
    }
}
