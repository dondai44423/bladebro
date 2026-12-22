//! Chrome/Xvfb binary discovery — PATH, common install locations, the Nix
//! store, and free-port allocation.

use super::*;

/// Find the Xvfb binary on this system. Linux-only.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn find_xvfb() -> Option<String> {
    // Common locations (NixOS system profile, standard paths).
    let candidates: &[&str] = &[
        "/run/current-system/sw/bin/Xvfb",
        "/usr/bin/Xvfb",
        "/usr/local/bin/Xvfb",
        "/opt/Xvfb/bin/Xvfb",
    ];
    for path in candidates {
        if is_executable(std::path::Path::new(path)) {
            return Some(path.to_string());
        }
    }
    // Try PATH.
    find_in_path("Xvfb")
}

/// Find the Chrome/Chromium binary on this system.
/// Caches automatic discovery in-process while the discovered binary remains
/// executable (respects live `CHROME_PATH` overrides on every call).
pub(crate) fn find_chrome() -> Result<String> {
    if let Ok(path) = std::env::var("CHROME_PATH") {
        if is_executable(std::path::Path::new(&path)) {
            return Ok(path);
        }
        return Err(BladeError::Other("CHROME_PATH is not an executable file; set it to the Chrome/Chromium binary or unset it for automatic discovery".into()));
    }

    static DISCOVERED: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
        std::sync::OnceLock::new();
    let cache = DISCOVERED.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(g) = cache.lock() {
        if let Some(ref p) = *g {
            if is_executable(std::path::Path::new(p)) {
                return Ok(p.clone());
            }
        }
    }

    let found = discover_chrome_uncached()?;
    if let Ok(mut g) = cache.lock() {
        *g = Some(found.clone());
    }
    Ok(found)
}

fn discover_chrome_uncached() -> Result<String> {
    let names = if cfg!(target_os = "macos") {
        &[
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ][..]
    } else if cfg!(target_os = "windows") {
        &["chrome", "chromium"][..]
    } else {
        &[
            "chromium",
            "google-chrome",
            "google-chrome-stable",
            "chromium-browser",
        ][..]
    };
    let found: Vec<(String, String)> = names
        .iter()
        .filter_map(|name| find_in_path(name).map(|path| (name.to_string(), path)))
        .collect();
    if let Some(path) = pick_browser(found) {
        return Ok(path);
    }

    let paths = common_paths();
    for path in &paths {
        if is_executable(std::path::Path::new(path)) {
            return Ok(path.to_string());
        }
    }

    // Windows per-user install (default when installing without admin rights).
    #[cfg(target_os = "windows")]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = format!("{local}\\Google\\Chrome\\Application\\chrome.exe");
        if is_executable(std::path::Path::new(&p)) {
            return Ok(p);
        }
    }

    let nix = std::path::Path::new("/nix/store").exists();
    if nix {
        if let Some(path) = find_in_nix_store() {
            return Ok(path);
        }
    }

    // Flatpak exports come after every native install (SteamOS and other
    // read-only-root distros have no other way to add a browser), but before
    // nix-shell, which may build or download a whole Chromium.
    #[cfg(target_os = "linux")]
    if let Some(path) = super::flatpak::find_flatpak_browser(&|key| std::env::var(key).ok()) {
        return Ok(path);
    }

    if nix {
        if let Some(path) = find_via_nix_shell() {
            return Ok(path);
        }
    }

    Err(BladeError::Other(if cfg!(target_os = "linux") {
        "Chrome/Chromium not found. Set CHROME_PATH env var, add chromium to PATH, or install Chrome (read-only systems such as SteamOS: `flatpak install flathub org.chromium.Chromium`).".into()
    } else {
        "Chrome/Chromium not found. Set CHROME_PATH env var, add chromium to PATH, or install Chrome.".into()
    }))
}

/// The browser to use among the PATH candidates: the first install that is
/// not snap-confined, else the first snap one. A snap-confined Chromium
/// (`/snap/bin/chromium`, what Ubuntu actually ships when you `apt install
/// chromium`) cannot read a hidden data root such as the default
/// `~/.local/state/blade` — its home interface excludes dot-directories — so
/// it is used only when no native install exists (issue #85 item 2). Within a
/// tier the name order is unchanged, so nobody's engine changes for a reason
/// other than the snap. Pure, so the ordering is tested without a PATH.
fn pick_browser(candidates: Vec<(String, String)>) -> Option<String> {
    let mut snap = None;
    for (_name, path) in candidates {
        if is_snap_confined(&path) {
            if snap.is_none() {
                snap = Some(path);
            }
        } else {
            return Some(path);
        }
    }
    snap
}

/// snapd's PATH entry point is `/snap/bin`; its payload lives under
/// `/var/lib/snapd`. Both are confined away from hidden home directories.
fn is_snap_confined(path: &str) -> bool {
    path.starts_with("/snap/") || path.starts_with("/var/lib/snapd/")
}

fn common_paths() -> Vec<&'static str> {
    let mut paths = Vec::new();
    if cfg!(target_os = "linux") {
        paths.extend([
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/opt/google/chrome/chrome",
            "/run/current-system/sw/bin/chromium",
            "/run/current-system/sw/bin/google-chrome",
            // Snap-confined Chromium last (cannot read hidden state dirs).
            "/snap/bin/chromium",
        ]);
    }
    if cfg!(target_os = "macos") {
        paths.extend([
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/usr/local/bin/google-chrome",
            "/opt/homebrew/bin/chromium",
        ]);
    }
    if cfg!(target_os = "windows") {
        paths.extend([
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ]);
    }
    paths
}

pub(super) fn find_in_path(cmd: &str) -> Option<String> {
    let path_var = std::env::var("PATH").ok()?;
    let sep = if cfg!(windows) { ';' } else { ':' };
    for dir in path_var.split(sep) {
        let full = std::path::Path::new(dir).join(cmd);
        if is_executable(&full) {
            return Some(full.to_string_lossy().to_string());
        }
        if cfg!(windows) {
            let with_exe = std::path::Path::new(dir).join(format!("{cmd}.exe"));
            if is_executable(&with_exe) {
                return Some(with_exe.to_string_lossy().to_string());
            }
        }
    }
    None
}

pub(super) fn is_executable(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.is_file()
            && path
                .metadata()
                .map(|m| m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn find_in_nix_store() -> Option<String> {
    if let Ok(output) = Command::new("fd")
        .args([
            "-t",
            "x",
            "-1",
            "chromium$",
            "/nix/store",
            "--max-depth",
            "3",
        ])
        .output()
    {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for line in stdout.lines() {
                if line.ends_with("/bin/chromium") {
                    return Some(line.to_string());
                }
            }
        }
    }
    if let Ok(output) = Command::new("find")
        .args([
            "/nix/store",
            "-maxdepth",
            "3",
            "-name",
            "chromium",
            "-type",
            "f",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if line.ends_with("/bin/chromium") {
                return Some(line.to_string());
            }
        }
    }
    None
}

fn find_via_nix_shell() -> Option<String> {
    let output = Command::new("nix-shell")
        .args(["-p", "chromium", "--run", "which chromium"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !path.is_empty() && is_executable(std::path::Path::new(&path)) {
        Some(path)
    } else {
        None
    }
}

pub(super) fn free_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .ok()
}

/// Inode of the exact loopback address the caller will connect to. A
/// listener on the same port in the other family proves no ownership.
/// Linux-only; `None` when `/proc` is unavailable or no listener exists.
#[cfg(target_os = "linux")]
fn listener_inode(addr: std::net::SocketAddr) -> Option<u64> {
    let want_port = format!("{:04X}", addr.port());
    let scan = |path: &str, prefixes: &[&str]| -> Option<u64> {
        let tcp = std::fs::read_to_string(path).ok()?;
        for line in tcp.lines().skip(1) {
            let mut f = line.split_whitespace();
            let Some(_sl) = f.next() else { continue };
            let Some(local) = f.next() else { continue };
            let Some(_rem) = f.next() else { continue };
            let Some(state) = f.next() else { continue };
            if state != "0A" {
                continue; // 0A = LISTEN
            }
            if !prefixes.iter().any(|p| local.starts_with(p)) {
                continue;
            }
            if local.rsplit(':').next() != Some(want_port.as_str()) {
                continue;
            }
            // Column 10 of the row carries the socket inode.
            return line.split_whitespace().nth(9).and_then(|i| i.parse().ok());
        }
        None
    };
    if addr.is_ipv6() {
        scan("/proc/net/tcp6", &["00000000000000000000000001000000:"])
    } else {
        scan("/proc/net/tcp", &["0100007F:"])
            .or_else(|| scan("/proc/net/tcp6", &["0000000000000000FFFF00000100007F:"]))
    }
}

#[cfg(target_os = "linux")]
fn loopback_listener_inode(port: u16) -> Option<u64> {
    listener_inode((std::net::Ipv4Addr::LOCALHOST, port).into())
}

/// True when the listening socket for `port` is held by the process `pid`
/// or by a descendant of it. The readiness gate uses this to require the
/// debug endpoint to belong to the Chrome we just spawned — a bare JSON
/// responder on the port could be any process that won the free_port
/// bind-release window.
///
/// The holder is not always the spawned pid: launchers that fork instead of
/// exec'ing (an AppImage's AppRun script, a shell wrapper) run the real
/// browser as their child, so the listener lives one level down. Accepting
/// the whole subtree keeps the same ownership proof — only processes we
/// started can be in it — while a listener from another process tree is
/// still refused (issue #57).
#[cfg(target_os = "linux")]
pub(crate) fn endpoint_owned_by_pid(port: u16, pid: u32) -> bool {
    let Some(ino) = loopback_listener_inode(port) else {
        return false;
    };
    if pid_holds_socket(pid, ino) {
        return true;
    }
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return false;
    };
    procs.flatten().any(|entry| {
        let Ok(candidate) = entry.file_name().to_string_lossy().parse::<u32>() else {
            return false;
        };
        candidate != pid
            && platform::pid_within_process_tree(candidate, pid)
            && pid_holds_socket(candidate, ino)
    })
}

/// True when ANY live process of this uid holds the loopback listener for
/// `port` AND looks like a Chromium-family browser. The attach lane uses
/// this as its liveness+identity proof: a stale DevToolsActivePort file or
/// an impostor squatting the remembered port fails it.
#[cfg(target_os = "linux")]
pub(crate) fn endpoint_owned_by_own_browser(addr: std::net::SocketAddr) -> bool {
    let dbg = std::env::var("BLADE_DBG_OWNERSHIP").is_ok();
    let port = addr.port();
    let Some(ino) = listener_inode(addr) else {
        if dbg {
            eprintln!("[ownership] port {port}: no listener found in /proc/net/tcp");
        }
        return false;
    };
    let uid = unsafe { libc::getuid() };
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return false;
    };
    let mut holders = 0usize;
    for e in procs.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if process_uid(pid) != Some(uid) {
            continue;
        }
        // Check cmdline first when not debugging: avoids reading /proc/<pid>/fd
        // for hundreds of non-browser processes on the host.
        if !dbg && !looks_like_chromium(pid) {
            continue;
        }
        if pid_holds_socket(pid, ino) {
            holders += 1;
            let chromeish = if dbg { looks_like_chromium(pid) } else { true };
            if dbg {
                let cmd = std::fs::read(format!("/proc/{pid}/cmdline"))
                    .map(|c| String::from_utf8_lossy(&c).replace('\0', " "))
                    .unwrap_or_default();
                eprintln!(
                    "[ownership] port {port} inode {ino}: pid {pid} holds socket; chromium-like={chromeish}; cmd={}",
                    crate::platform::truncate_utf8(&cmd, 120)
                );
            }
            if chromeish {
                return true;
            }
        }
    }
    if dbg && holders == 0 {
        eprintln!("[ownership] port {port} inode {ino}: no same-uid process holds the socket");
    }
    false
}

/// Live processes of this user whose command line carries exactly
/// `--user-data-dir=<dir>` (the spelling `flags` passes). Teardown uses it to
/// reach browser processes that left the launcher's process group — Flatpak's
/// portal spawns Chromium's zygote and utility sandboxes in its own session.
/// A session dir is unique to one bladebro process, so a match is ours; the
/// token must end at a separator so `sess-1` never matches `sess-10`.
#[cfg(target_os = "linux")]
pub(crate) fn processes_on_user_data_dir(dir: &std::path::Path) -> Vec<u32> {
    let needle = format!("--user-data-dir={}", dir.display()).into_bytes();
    let uid = unsafe { libc::getuid() };
    let me = std::process::id();
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    procs
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<u32>().ok())
        .filter(|&pid| pid != me && process_uid(pid) == Some(uid))
        .filter(|&pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|cmdline| platform::cmdline_has_token(&cmdline, &needle))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn pid_holds_socket(pid: u32, inode: u64) -> bool {
    let want = format!("socket:[{inode}]");
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    fds.flatten().any(|e| {
        std::fs::read_link(e.path())
            .ok()
            .and_then(|p| p.to_str().map(|s| s == want))
            .unwrap_or(false)
    })
}

#[cfg(target_os = "linux")]
fn process_uid(pid: u32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|v| v.split_whitespace().next())
        .and_then(|u| u.parse().ok())
}

#[cfg(target_os = "linux")]
fn looks_like_chromium(pid: u32) -> bool {
    // Shared with the orphan reaper: both must read Chromium's rewritten
    // (space-joined) argv the same way.
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .is_ok_and(|cmdline| crate::platform::cmdline_is_chromium(&cmdline))
}

/// Non-Linux: no /proc, so the ownership checks are skipped (verification
/// is Linux-only; documented residual).
#[cfg(not(target_os = "linux"))]
pub(crate) fn endpoint_owned_by_pid(_port: u16, _pid: u32) -> bool {
    true
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn endpoint_owned_by_own_browser(_addr: std::net::SocketAddr) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #85 item 2: a native Google Chrome must win over a snap-confined
    /// Chromium, while a native Chromium still wins over Chrome and the name
    /// order is untouched within each tier.
    #[test]
    fn snap_confined_chromium_yields_to_a_native_install() {
        let c = |name: &str, path: &str| (name.to_string(), path.to_string());
        assert_eq!(
            pick_browser(vec![
                c("chromium", "/snap/bin/chromium"),
                c("google-chrome", "/usr/bin/google-chrome"),
            ])
            .as_deref(),
            Some("/usr/bin/google-chrome")
        );
        assert_eq!(
            pick_browser(vec![
                c("chromium", "/usr/bin/chromium"),
                c("google-chrome", "/usr/bin/google-chrome"),
            ])
            .as_deref(),
            Some("/usr/bin/chromium"),
            "a native chromium keeps its first place"
        );
        assert_eq!(
            pick_browser(vec![c("chromium", "/snap/bin/chromium")]).as_deref(),
            Some("/snap/bin/chromium"),
            "a snap install is still used when it is all there is"
        );
        assert_eq!(pick_browser(Vec::new()), None);
    }

    #[test]
    fn executable_candidates_reject_directories_and_non_executable_files() {
        let root = std::env::temp_dir().join(format!("blade-discover-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(
            !is_executable(&root),
            "a searchable directory is not a browser executable"
        );
        let file = root.join("chrome");
        std::fs::write(&file, b"fixture").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(!is_executable(&file));
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(is_executable(&file));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Issue #57: an AppImage's AppRun forks the real browser instead of
    /// exec'ing it, so the debug port is held by a child of the PID bladebro
    /// spawned. The ownership gate must accept that subtree and still refuse
    /// a listener that belongs to a different process tree.
    #[cfg(target_os = "linux")]
    #[test]
    fn endpoint_ownership_accepts_a_listener_forked_by_the_spawned_wrapper() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        let python3 = Command::new("python3")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !python3 {
            eprintln!("python3 unavailable; skipping forked-launcher ownership test");
            return;
        }

        // The wrapper forks and waits (AppRun's exact shape): the spawned pid
        // never holds the listener itself.
        let script = "python3 -c 'import socket,time; s=socket.socket(); \
                      s.bind((\"127.0.0.1\",0)); print(s.getsockname()[1], flush=True); \
                      s.listen(1); time.sleep(30)' & wait";
        let mut wrapper = Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn forking wrapper");
        let mut port_line = String::new();
        BufReader::new(wrapper.stdout.take().expect("wrapper stdout"))
            .read_line(&mut port_line)
            .expect("read listener port");
        let port: u16 = port_line.trim().parse().expect("listener port");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut accepted = false;
        while std::time::Instant::now() < deadline {
            if endpoint_owned_by_pid(port, wrapper.id()) {
                accepted = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        let mut unrelated = Command::new("sleep")
            .arg("5")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn unrelated process");
        let refused_outside = !endpoint_owned_by_pid(port, unrelated.id());

        // Locate the forked listener and prove shutdown reaps it.
        let inode = loopback_listener_inode(port).expect("listener inode");
        let listener_pid = std::fs::read_dir("/proc")
            .expect("scan /proc")
            .flatten()
            .filter_map(|e| e.file_name().to_string_lossy().parse::<u32>().ok())
            .find(|pid| {
                *pid != wrapper.id()
                    && crate::platform::pid_within_process_tree(*pid, wrapper.id())
                    && pid_holds_socket(*pid, inode)
            })
            .expect("forked listener pid");

        let _ = unrelated.kill();
        let _ = unrelated.wait();
        // A direct-pid kill would leave the forked browser running.
        crate::platform::shutdown_child(&mut wrapper);
        let mut listener_gone = false;
        for _ in 0..40 {
            if !crate::platform::process_alive(listener_pid) {
                listener_gone = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        assert!(
            accepted,
            "a listener held by a descendant of the spawned launcher is owned by it"
        );
        assert!(
            refused_outside,
            "a listener outside the spawned process tree must still be refused"
        );
        assert!(
            listener_gone,
            "shutdown must terminate the forked browser, not only the launcher"
        );
    }
}
