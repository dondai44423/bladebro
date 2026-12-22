//! Cross-platform process management and paths.
//!
//! Every OS-specific operation lives here. The rest of the codebase
//! calls these helpers — no `#[cfg]` outside this module (except for
//! transport-level differences that can't be abstracted).
//! `windows_job` owns kernel cleanup of the driver's browser descendants;
//! `signals` owns the long-lived servers' termination-signal listeners.

use std::path::PathBuf;
use std::process::Child;
mod signals;
#[cfg(windows)]
mod windows_job;
pub(crate) use signals::ShutdownSignals;
#[cfg(unix)]
use std::time::Duration;
#[cfg(windows)]
pub(crate) use windows_job::guard_browser_process_tree;

use std::sync::atomic::{AtomicI32, Ordering};

/// The user's home directory.
pub fn home_dir() -> PathBuf {
    #[cfg(unix)]
    {
        if let Ok(h) = std::env::var("HOME") {
            if !h.trim().is_empty() {
                return PathBuf::from(h);
            }
        }
        // HOME unset or empty (cron, services, sanitized envs): ask the
        // password database for the account's real home. Falling straight
        // to /tmp put the cookie-bearing data dir in a shared directory.
        // getpwuid_r (not getpwuid): home_dir may run on any tokio worker.
        unsafe {
            let mut buf = [0 as libc::c_char; 1024];
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut result: *mut libc::passwd = std::ptr::null_mut();
            if libc::getpwuid_r(
                libc::getuid(),
                &mut pwd,
                buf.as_mut_ptr(),
                buf.len(),
                &mut result,
            ) == 0
                && !result.is_null()
                && !pwd.pw_dir.is_null()
            {
                let dir = std::ffi::CStr::from_ptr(pwd.pw_dir)
                    .to_string_lossy()
                    .to_string();
                if !dir.trim().is_empty() {
                    return PathBuf::from(dir);
                }
            }
        }
        PathBuf::from("/tmp")
    }
    #[cfg(windows)]
    {
        std::env::var("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("C:\\Users\\Default"))
    }
}

/// The Bladebro data directory. Resolution order:
/// 1. `BLADE_HOME` (explicit override, highest priority).
/// 2. Unix: `$XDG_STATE_HOME/blade` when `XDG_STATE_HOME` is set.
/// 3. Unix: `$HOME/.local/state/blade` when that parent exists or can be
///    created (a `.local` dir already present is enough).
/// 4. Unix: `$HOME/.blade` (legacy default; kept for minimal setups).
///    Windows: `%USERPROFILE%\.blade`.
///
/// Migration-free upgrade: when a DEFAULT resolution (cases 2-4, not an
/// explicit `BLADE_HOME`) lands somewhere other than the legacy dir while
/// `~/.blade` already holds Bladebro state, the legacy dir wins. An
/// upgraded install must never silently split its state in two.
pub fn blade_dir() -> PathBuf {
    // Isolated sessions (and most agent hosts) set an explicit root. Don't
    // walk the user's home for legacy files on every request in that case.
    if let Ok(root) = std::env::var("BLADE_HOME") {
        if !root.trim().is_empty() {
            return PathBuf::from(root);
        }
    }
    let home = home_dir();
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let legacy = home.join(".blade");
    resolve_blade_dir(
        &home,
        &env,
        dir_has_state(&legacy),
        local_state_creatable(&home),
    )
}

/// Where the browser saves downloads (`Page.setDownloadBehavior`). A
/// sandboxed launch (Flatpak) shares this exact dir into the sandbox, so
/// both sides take it from here.
pub fn downloads_dir() -> PathBuf {
    blade_dir().join("downloads")
}

/// Can `$HOME/.local/state/blade` be created? True when the parent exists
/// or `.local` does (so `state`/`blade` only need a mkdir under it).
fn local_state_creatable(home: &std::path::Path) -> bool {
    home.join(".local").join("state").exists() || home.join(".local").exists()
}

/// Pure resolution core (tested directly; no env mutation or FS checks in
/// tests — the two FS facts are injected as flags).
fn resolve_blade_dir(
    home: &std::path::Path,
    env: &dyn Fn(&str) -> Option<String>,
    legacy_has_state: bool,
    local_state_creatable: bool,
) -> PathBuf {
    // 1. Explicit override wins unconditionally.
    if let Some(v) = env("BLADE_HOME").filter(|v| !v.trim().is_empty()) {
        return PathBuf::from(v);
    }
    let legacy = home.join(".blade");
    #[cfg(windows)]
    {
        // Windows has no XDG fallbacks; the flags exist for the Unix path.
        let _ = (legacy_has_state, local_state_creatable);
        legacy
    }
    #[cfg(not(windows))]
    {
        // 2. XDG_STATE_HOME, then 3. HOME/.local/state (existing or creatable).
        let mut resolved = None;
        if let Some(xdg) = env("XDG_STATE_HOME").filter(|v| !v.trim().is_empty()) {
            resolved = Some(PathBuf::from(xdg).join("blade"));
        } else if local_state_creatable {
            resolved = Some(home.join(".local").join("state").join("blade"));
        }
        let resolved = resolved.unwrap_or_else(|| legacy.clone());
        // Migration-free fallback: an existing install keeps its legacy dir.
        if resolved != legacy && legacy_has_state {
            return legacy;
        }
        resolved
    }
}

/// Does `~/.blade` hold Bladebro state? (Any known artifact, not just a
/// directory that happens to exist.)
fn dir_has_state(legacy: &std::path::Path) -> bool {
    if !legacy.is_dir() {
        return false;
    }
    const MARKS: &[&str] = &[
        ".fingerprint.json",
        "logins.json",
        "knowledge",
        ".warmed",
        "profile",
        "profiles",
        "sessions",
        "artifacts",
        "downloads",
        "cli.sock",
    ];
    MARKS.iter().any(|m| legacy.join(m).exists())
}

/// Create a directory and set restrictive permissions (0700 on Unix).
/// SECURITY: Session files, fingerprints, and backups contain sensitive
/// data (cookies, auth tokens). Without explicit permissions, they get
/// the process umask (often 755/644), making them world-readable.
/// Apply the mode at mkdir time. Walking back to chmod a newly-created
/// tree also changed pre-existing directories reached through `..`.
pub fn secure_create_dir_all(path: &std::path::Path) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

tokio::task_local! {
    // The caller of a daemon can change directories between requests.
    // Scope it to dispatch so nested plans resolve paths after interpolation
    // without mutating the process cwd or redirecting the browser profile.
    pub(crate) static CLI_CWD: Option<PathBuf>;
}

pub(crate) fn output_path(path: &str) -> std::io::Result<PathBuf> {
    let path = std::path::Path::new(path);
    if path.is_relative() {
        if let Ok(cwd) = CLI_CWD.try_with(Clone::clone) {
            let cwd = cwd.filter(|p| p.is_absolute()).ok_or_else(|| {
                std::io::Error::other(
                    "cannot resolve the CLI working directory — use an absolute output path",
                )
            })?;
            return Ok(cwd.join(path));
        }
    }
    Ok(path.to_path_buf())
}

/// Write a file with restrictive permissions (0600 on Unix).
/// SECURITY: Session files contain cookies and localStorage — world-readable
/// by default (644). This ensures only the owner can read them.
pub fn secure_write_file(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    write_private_file(path, data, true)
}

/// Create a private export exclusively, including when two writers passed
/// their preflight checks before either finished rendering.
pub(crate) fn secure_create_file(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    write_private_file(path, data, false)
}

fn write_private_file(path: &std::path::Path, data: &[u8], replace: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_WRITE: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .as_nanos();
    let tmp = parent.join(format!(
        ".blade-write-{}-{timestamp}-{}",
        std::process::id(),
        NEXT_WRITE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // A create collision is not our file to remove on the failure path.
    let output = if replace { &tmp } else { path };
    let mut file = options.open(output)?;
    let result: std::io::Result<()> = (|| {
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        if replace {
            std::fs::rename(&tmp, path)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(output);
    }
    result?;
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// Spell a path the way the write-path checks compare it: strip Windows
/// verbatim prefixes (`\\?\C:\…`, `\\?\UNC\server\share`) and normalize
/// separators to `/`. Windows `canonicalize` returns verbatim paths, so a
/// lexical prefix check (`c:/windows`) would otherwise silently never match.
fn plain_spelling(path: &std::path::Path) -> String {
    const VERBATIM: &str = r"\\?\";
    const VERBATIM_UNC: &str = r"\\?\UNC\";
    let s = path.to_string_lossy().into_owned();
    let s = if let Some(rest) = s.strip_prefix(VERBATIM_UNC) {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(VERBATIM) {
        rest.to_string()
    } else {
        s
    };
    s.replace('\\', "/")
}

/// Resolve `.` and `..` by spelling alone, without touching the filesystem
/// (the path need not exist, and symlinks are not followed).
fn lexically_normalized(path: &std::path::Path) -> std::path::PathBuf {
    let mut normalized = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            std::path::Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Validate a file write path to prevent writing to system directories.
/// SECURITY: Blocks path traversal attacks that could overwrite critical
/// system files (e.g., /etc/cron.d, /usr/bin, /boot) via prompt injection,
/// plus credential stores and shell-startup files in the user's home
/// (~/.ssh, ~/.gnupg, ~/.bashrc, ...) — the classic persistence/exfiltration
/// sinks a prompt-injected page would target.
/// Returns Ok(()) if safe, Err(message) if blocked.
pub fn validate_write_path(path: &std::path::Path) -> Result<(), String> {
    let canonical = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };

    // Normalize the path (resolve . and .. without requiring the file to exist).
    let normalized = lexically_normalized(&canonical);
    // Symlink resolution: canonicalize the deepest EXISTING ancestor and
    // re-append the untouched tail. A path spelled through a symlink
    // (~/drop → /etc) must not pass on its harmless-looking spelling — the
    // pre-fix check never resolved symlinks. An existing FINAL symlink
    // resolves too, so the write target itself is what gets checked.
    let mut probe = normalized.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !probe.exists() {
        match (probe.file_name(), probe.parent()) {
            (Some(name), Some(parent)) if parent != probe => {
                tail.push(name.to_os_string());
                probe = parent.to_path_buf();
            }
            _ => break,
        }
    }
    // The caller's spelling, kept for checks that must match both what was
    // written and what it resolves to (see the blocked-prefix loop below).
    let lexical = plain_spelling(&normalized);
    let normalized = match std::fs::canonicalize(&probe) {
        Ok(base) => {
            let mut p = base;
            for c in tail.iter().rev() {
                p.push(c);
            }
            p
        }
        Err(_) => normalized,
    };
    let path_str = plain_spelling(&normalized);
    let lower = path_str.to_lowercase();

    #[cfg(unix)]
    {
        let blocked_prefixes: &[&str] = &[
            "/etc",
            "/usr",
            "/bin",
            "/sbin",
            "/boot",
            "/dev",
            "/proc",
            "/sys",
            "/var/log",
            "/var/spool",
            "/root",
            "/lib",
            "/lib64",
            "/run",
            "/snap",
        ];
        for prefix in blocked_prefixes {
            // Three spellings must all match: what the caller wrote
            // (`lexical`), what it resolves to (`path_str`), and the
            // platform's own real spelling of the blocked directory — on
            // macOS /etc is a symlink to /private/etc, so a canonicalized
            // path would otherwise slip past a lexical-only compare.
            let resolved = std::fs::canonicalize(prefix)
                .ok()
                .map(|p| plain_spelling(&p));
            let hit = path_under_prefix(&path_str, prefix)
                || path_under_prefix(&lexical, prefix)
                || resolved
                    .as_deref()
                    .is_some_and(|r| path_under_prefix(&path_str, r));
            if hit {
                return Err(format!(
                    "blocked: writing to system directory ({prefix}) is not allowed"
                ));
            }
        }
    }

    #[cfg(windows)]
    {
        let blocked_win: &[&str] = &[
            "c:/windows",
            "c:/program files",
            "c:/program files (x86)",
            "c:/programdata/microsoft/windows/start menu",
        ];
        for prefix in blocked_win {
            if lower.starts_with(prefix) {
                return Err(format!(
                    "blocked: writing to system directory ({prefix}) is not allowed"
                ));
            }
        }
        // Autostart persistence: the per-user Startup folder.
        if lower.contains("/microsoft/windows/start menu/programs/startup") {
            return Err("blocked: writing to the Windows Startup folder is not allowed".into());
        }
    }

    // Credential/config sinks that exist anywhere in the path (any home).
    // A prompt-injected page convincing the agent to write here gains
    // persistence (rc files) or steals credentials (.ssh/.aws/.gnupg).
    const BLOCKED_COMPONENTS: &[&str] = &[
        ".ssh", ".gnupg", ".aws", ".kube", ".docker", ".config", ".gnome", ".git", ".cargo", ".m2",
        ".vscode", ".atom",
    ];
    for comp in normalized
        .components()
        .filter_map(|c| c.as_os_str().to_str())
    {
        let cl = comp.to_lowercase();
        if BLOCKED_COMPONENTS.contains(&cl.as_str())
            || cl == "authorized_keys"
            || cl == "known_hosts"
            || cl == "id_rsa"
            || cl.starts_with("id_rsa.")
            || cl.starts_with("id_ed25519")
            || cl.starts_with("id_ecdsa")
            // npm config files: user-level ~/.npmrc, per-project ./.npmrc
            // (which outranks the user file — a `registry=` line there
            // redirects installs and runs attacker-served tarballs'
            // install scripts), and the Windows per-user global
            // %APPDATA%\npm\etc\npmrc.
            || cl == ".npmrc"
            || cl == "npmrc"
            // Project env files (.env.local/.env.production/...) are read
            // by Next.js/Vite/dotenv-style tooling; `.env` alone used to be
            // rc-blocked inside $HOME only.
            || cl == ".env"
            || cl.starts_with(".env.")
            // Conda / yarn / pip user configs — the same poison-the-
            // toolchain class as .npmrc.
            || cl == ".condarc"
            || cl == ".yarnrc"
            || cl == ".yarnrc.yml"
            || cl == ".pypirc"
        {
            return Err(format!(
                "blocked: writing to credential/config location ({comp}) is not allowed"
            ));
        }
    }
    // systemd user-unit persistence spans multiple components.
    if lower.contains("/.local/share/systemd/") {
        return Err("blocked: writing to systemd user units is not allowed".into());
    }

    // Shell startup files directly in the home directory (~/.bashrc etc.).
    let file_name = normalized
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    const RC_FILES: &[&str] = &[
        ".bashrc",
        ".bash_profile",
        ".bash_logout",
        ".bash_aliases",
        ".profile",
        ".zshrc",
        ".zprofile",
        ".zshenv",
        ".zlogin",
        ".kshrc",
        ".cshrc",
        ".gitconfig",
        ".tmux.conf",
        ".xinitrc",
        ".xsession",
        ".xprofile",
        ".crontab",
        ".vimrc",
        ".exrc",
        ".curlrc",
        ".wgetrc",
        ".netrc",
        ".env",
    ];
    // Check both the caller's and the resolved spelling: canonicalizing a
    // path under a symlinked HOME root (e.g. /home → /var/home) rewrites it
    // past the user's own $HOME spelling, which must not unlock rc files.
    let under = |h: String| {
        let h = h.replace('\\', "/");
        let prefix = format!("{h}/");
        [&path_str, &lexical]
            .iter()
            .any(|p| p.as_str() == h.as_str() || p.as_str().starts_with(prefix.as_str()))
    };
    let in_home = std::env::var("HOME").map(under).unwrap_or(false)
        || std::env::var("USERPROFILE").map(under).unwrap_or(false);
    if in_home && RC_FILES.contains(&file_name.as_str()) {
        return Err(format!(
            "blocked: writing to shell/config startup file ({file_name}) is not allowed"
        ));
    }

    Ok(())
}

/// Validate a local file READ whose bytes are forwarded into the driven
/// page (`act upload` → `DOM.setFileInputFiles`). SECURITY: everything set
/// here is delivered to the page — an untrusted origin — so this is a
/// disclosure sink, not a neutral file picker: a prompt-injected page
/// steers the agent toward exactly the credential locations the write path
/// blocks, plus bladebro's own cleartext credential stores under the data
/// dir (logins.json, sessions/, realbrowser templates). The artifacts dir
/// stays uploadable — it is the sanctioned file-exchange zone.
///
/// Absolute paths only: Chrome cannot resolve relative or `~` spellings
/// (they yield an unreadable File and crash the browser process), so
/// refusing them here turns a crash into a clean error.
pub fn validate_upload_path(path: &std::path::Path) -> Result<(), String> {
    validate_upload_path_at(path, &blade_dir())
}

/// The system directory an upload source lies in, if any. Both spellings
/// must be checked, as the write guard does: what the caller wrote and what
/// it resolves to. On NixOS most of /etc is symlinks into /nix/store, so the
/// resolved spelling alone let `/etc/hostname` through. The platform's own
/// spelling of each directory counts too (macOS /etc is /private/etc).
/// Segment-boundary prefix match so `/etc` blocks `/etc` and `/etc/passwd`,
/// never `/etcetera/report.pdf`.
#[cfg(unix)]
fn path_under_prefix(p: &str, prefix: &str) -> bool {
    p == prefix
        || p.strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(unix)]
fn upload_system_prefix(spelled: &str, resolved: &str) -> Option<&'static str> {
    const BLOCKED: &[&str] = &[
        "/etc",
        "/usr",
        "/bin",
        "/sbin",
        "/boot",
        "/dev",
        "/proc",
        "/sys",
        "/var/log",
        "/var/spool",
        "/root",
        "/lib",
        "/lib64",
        "/run",
        "/snap",
    ];
    BLOCKED.iter().copied().find(|prefix| {
        let real_prefix = std::fs::canonicalize(prefix)
            .ok()
            .map(|p| plain_spelling(&p));
        path_under_prefix(resolved, prefix)
            || path_under_prefix(spelled, prefix)
            || real_prefix
                .as_deref()
                .is_some_and(|r| path_under_prefix(resolved, r))
    })
}

/// [`validate_upload_path`] with the data dir injected (tests pass a
/// scratch root instead of mutating global env).
pub fn validate_upload_path_at(
    path: &std::path::Path,
    data_dir: &std::path::Path,
) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!(
            "blocked: upload requires an absolute file path (got {:?}) — the browser cannot read relative or ~ spellings",
            path.display()
        ));
    }
    // Resolve symlinks fully: the check must see the real target, and a
    // non-existent or unreadable source is a clean error here instead of
    // a browser crash later.
    let resolved = std::fs::canonicalize(path)
        .map_err(|e| format!("upload source cannot be read: {} ({e})", path.display()))?;
    if !resolved.is_file() {
        return Err(format!(
            "upload source is not a regular file: {}",
            path.display()
        ));
    }
    let path_str = plain_spelling(&resolved);

    #[cfg(unix)]
    if let Some(prefix) =
        upload_system_prefix(&plain_spelling(&lexically_normalized(path)), &path_str)
    {
        return Err(format!(
            "blocked: uploading from a system location ({prefix}) is not allowed"
        ));
    }

    #[cfg(windows)]
    {
        let lower = path_str.to_lowercase();
        for prefix in ["c:/windows", "c:/program files", "c:/program files (x86)"] {
            if lower.starts_with(prefix) {
                return Err(format!(
                    "blocked: uploading from a system location ({prefix}) is not allowed"
                ));
            }
        }
    }

    // Credential/config locations, same families the write side blocks.
    const BLOCKED_COMPONENTS: &[&str] = &[
        ".ssh", ".gnupg", ".aws", ".kube", ".docker", ".config", ".gnome",
    ];
    for comp in resolved.components().filter_map(|c| c.as_os_str().to_str()) {
        let cl = comp.to_lowercase();
        if BLOCKED_COMPONENTS.contains(&cl.as_str())
            || cl == "authorized_keys"
            || cl == "known_hosts"
            || cl == "id_rsa"
            || cl.starts_with("id_rsa.")
            || cl.starts_with("id_ed25519")
            || cl.starts_with("id_ecdsa")
            || cl == ".netrc"
            || cl == "netrc"
            || cl == ".npmrc"
            || cl == "npmrc"
            || cl == ".git-credentials"
            || cl == ".pypirc"
            || cl == ".condarc"
        {
            return Err(format!(
                "blocked: uploading from a credential/config location ({comp}) is not allowed"
            ));
        }
    }

    // Bladebro's own data stores — the complete session jar, saved
    // sessions, profile templates, the rb clone of the user's real profile.
    // The artifacts dir is the sanctioned exchange zone and stays
    // uploadable.
    let resolve_dir = |dir: &std::path::Path| -> std::path::PathBuf {
        match std::fs::canonicalize(dir) {
            Ok(p) => p,
            Err(_) => match dir.parent().and_then(|p| std::fs::canonicalize(p).ok()) {
                Some(parent) => parent.join(dir.file_name().unwrap_or_default()),
                None => dir.to_path_buf(),
            },
        }
    };
    let data_c = resolve_dir(data_dir);
    let artifacts_c = resolve_dir(&data_c.join("artifacts"));
    let in_data = resolved.starts_with(&data_c);
    let in_artifacts = resolved.starts_with(&artifacts_c);
    // The legacy ~/.blade spelling can hold state even when the active dir
    // resolves elsewhere (migration keeps one dir; a stale second copy is
    // exactly what an attacker would aim at).
    let legacy_c = resolve_dir(&home_dir().join(".blade"));
    let in_legacy =
        resolved.starts_with(&legacy_c) && !resolved.starts_with(legacy_c.join("artifacts"));
    if (in_data && !in_artifacts) || in_legacy {
        return Err(format!(
            "blocked: uploading from bladebro's data directory is not allowed ({} — use the artifacts dir)",
            resolved.display()
        ));
    }

    Ok(())
}

/// Re-tighten the sensitive parts of an EXISTING state tree on every
/// launch. SECURITY: the 0600/0700 discipline is creation-time-only; trees
/// created by pre-3.2.0 binaries — or restored through a mode-stripping
/// transfer (cloud sync, permission-less filesystems) — keep
/// world-readable cookie-bearing files (`sessions/*.json`, `logins.json`,
/// ...) indefinitely. Only components owned by the current uid are
/// touched — foreign-owned components are left as-is (never silently
/// legitimize a pre-planted tree). Exec bits are never stripped (downloaded
/// binaries, backups).
#[cfg(unix)]
pub fn reharden_state_tree(root: &std::path::Path) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let uid = unsafe { libc::getuid() };
    let owned = |p: &std::path::Path| std::fs::metadata(p).ok().filter(|m| m.uid() == uid);
    let dir700 = |p: &std::path::Path| {
        if owned(p).is_some() {
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700));
        }
    };
    // 0600, but never strip an exec bit (downloaded binaries, backups).
    let file600 = |p: &std::path::Path| {
        if let Some(m) = owned(p) {
            if m.permissions().mode() & 0o111 == 0 {
                let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
            }
        }
    };
    dir700(root);
    for name in ["logins.json", ".fingerprint.json", "realbrowser.json"] {
        file600(&root.join(name));
    }
    // Saved sessions hold complete cookie sets + localStorage; knowledge
    // and artifacts hold captured page state. Bounded two-level walk.
    // Profile template trees are excluded: copy_profile recreates their
    // dirs 0700 at every sync-back; backups keep their modes for rollback.
    for name in ["sessions", "knowledge", "artifacts", "downloads"] {
        let dir = root.join(name);
        dir700(&dir);
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    dir700(&p);
                    if let Ok(rd2) = std::fs::read_dir(&p) {
                        for e2 in rd2.flatten() {
                            file600(&e2.path());
                        }
                    }
                } else {
                    file600(&p);
                }
            }
        }
    }
}

/// Open a file for reading without following a final-component symlink.
/// SECURITY: the sidecar files (logins.json, sessions/*.json) are
/// trust-bearing — a pre-planted symlink must be a refusal, not a read
/// through to attacker-authored bytes that get re-injected into the
/// browser. On Unix this is atomic (O_NOFOLLOW); elsewhere a lexical
/// pre-check stands in (Windows symlink creation needs elevation).
pub fn open_nofollow(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        if std::fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(std::io::Error::other("refusing to read through a symlink"));
        }
        std::fs::File::open(path)
    }
}

/// Read a whole file without following a final-component symlink.
pub fn read_file_nofollow(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut f = open_nofollow(path)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(buf)
}

/// Walk a directory's ancestors (root → parent): every existing component
/// must be a real directory — or an OS-owned symlink, which only the OS
/// itself can place (macOS /var → private/var, /tmp → private/tmp) — owned
/// by this uid or the OS (root on Linux/macOS; on Android there is no root
/// in the app-visible chain: the system UID 1000 owns /data and the
/// /system links, and no co-resident app uid can write a 0770/0755
/// system-owned component), and not group/other-writable unless sticky (the
/// /tmp case — /tmp is root-owned 1777, and stickiness is what makes
/// creation inside it safe; a non-sticky world-writable ancestor lets any
/// local user replace this process's freshly created directory with a
/// symlink between creation and use). Used for the operator-override
/// profile lanes, where the destination can be far outside the 0700 state
/// tree.
pub fn validate_dir_ancestors(path: &std::path::Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let uid = unsafe { libc::getuid() };
        let mut cur = std::path::PathBuf::new();
        let components: Vec<_> = path.components().collect();
        let Some((_last, ancestors)) = components.split_last() else {
            return Ok(());
        };
        for comp in ancestors {
            cur.push(comp);
            let md = match std::fs::symlink_metadata(&cur) {
                Ok(m) => m,
                Err(_) => continue, // not there yet — creation handles it
            };
            if md.file_type().is_symlink() {
                // Root-owned symlinks are the OS's own layout — macOS
                // /var → private/var, /tmp → private/tmp; merged-/usr
                // /bin → usr/bin. A local co-user cannot create a
                // root-owned entry, so these are trusted; any other
                // symlink is an attacker-plantable redirect and refuses.
                let os_owned = md.uid() == 0 || (cfg!(target_os = "android") && md.uid() == 1000);
                if !os_owned {
                    return Err(format!(
                        "{} resolves through a symlink — refusing it",
                        cur.display()
                    ));
                }
                continue;
            }
            if !md.is_dir() {
                return Err(format!("{} is not a directory", cur.display()));
            }
            let os_owned = md.uid() == 0 || (cfg!(target_os = "android") && md.uid() == 1000);
            if !os_owned && md.uid() != uid {
                return Err(format!(
                    "{} is owned by another user — refusing it",
                    cur.display()
                ));
            }
            let mode = md.permissions().mode();
            // On Android the OS-owned chain is 0770/0771 (system:system), and
            // the system group is OS machinery, not a co-user: untrusted app
            // uids are neither that uid nor that group and fall under "other",
            // which holds no write bit there. Pinned to AID_SYSTEM both ways so
            // the relaxation can never cover some other group with real members.
            let group_ok = cfg!(target_os = "android")
                && md.uid() == 1000
                && md.gid() == 1000
                && mode & 0o022 == 0o020;
            if mode & 0o022 != 0 && mode & 0o1000 == 0 && !group_ok {
                return Err(format!(
                    "{} is group/other-writable and not sticky — refusing it",
                    cur.display()
                ));
            }
        }
    }
    // Non-unix hosts have no comparable ownership/mode model; the caller's
    // portable checks (symlink, is-dir) still run.
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Char-safe string truncation. Byte slicing (`&s[..n]`) panics when `n`
/// lands inside a multi-byte UTF-8 char — and these strings are often
/// page-controlled (URLs, exception messages), so a malicious page could
/// crash the daemon. Returns the longest prefix of at most `n` bytes that
/// ends on a char boundary.
pub fn truncate_utf8(s: &str, n: usize) -> &str {
    if n >= s.len() {
        return s;
    }
    let mut end = n;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Is this process alive?
pub fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    if pid > i32::MAX as u32 {
        return false;
    }
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(pid as i32, 0) == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
    #[cfg(windows)]
    {
        // tasklist /FI "PID eq 1234" /NH — if the process exists, output
        // contains the PID; if not, output says "No tasks".
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout).lines().any(|line| {
                    line.split(',')
                        .nth(1)
                        .and_then(|field| field.trim_matches('"').parse::<u32>().ok())
                        == Some(pid)
                })
            })
            .unwrap_or(false)
    }
}

/// Is this executable file name a Chromium-family browser? Case and a
/// `.exe` suffix are ignored, and spaces read as dashes so macOS bundle names
/// (`Google Chrome`, `Brave Browser`, `Microsoft Edge`) match the Linux
/// package names. A `-suffix` covers channels and wrappers
/// (`google-chrome-beta`, `vivaldi-bin`, `Google Chrome for Testing`).
pub fn exe_name_is_chromium(name: &str) -> bool {
    let lower = name.to_lowercase();
    let name = lower
        .strip_suffix(".exe")
        .unwrap_or(&lower)
        .replace(' ', "-");
    [
        "chrome",
        "chromium",
        "chromium-browser",
        "google-chrome",
        "google-chrome-stable",
        "chrome_crashpad_handler",
        "brave",
        "brave-browser",
        "helium",
        "microsoft-edge",
        "msedge",
        "vivaldi",
        "opera",
    ]
    .iter()
    .any(|f| name == *f || name.starts_with(&format!("{f}-")))
}

/// Is this `/proc/<pid>/cmdline` image a Chromium-family browser process?
///
/// Two readings of argv[0], because Chromium rewrites its own argv block
/// into ONE space-joined string early in startup (measured live: Flatpak
/// Chromium's browser process reads `/app/chromium/chrome --enable-…
/// --user-data-dir=…` plus a single trailing NUL), so the NUL-separated
/// first entry is the whole command line; the first NUL-or-space token is
/// the executable then. The NUL entry alone still covers an install path
/// with spaces in the kernel's normal form. A file name containing a space
/// is never an executable here — it is the tail of a rewritten line.
pub fn cmdline_is_chromium(cmdline: &[u8]) -> bool {
    let first_arg = cmdline.split(|b| *b == 0).next().unwrap_or_default();
    let first_token = cmdline
        .split(|b| *b == 0 || *b == b' ')
        .find(|tok| !tok.is_empty())
        .unwrap_or_default();
    [first_arg, first_token].iter().any(|exe| {
        let exe = String::from_utf8_lossy(exe);
        std::path::Path::new(exe.as_ref())
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| !n.contains(' ') && exe_name_is_chromium(n))
    })
}

/// Is this process a Chrome/Chromium-family browser process?
pub fn process_is_chrome(pid: u32) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|cmdline| cmdline_is_chromium(&cmdline))
    }
    #[cfg(target_os = "macos")]
    {
        // `comm` is the executable path; the substring test is kept so
        // nothing recognised before is lost, the name list adds Brave/Edge/…
        std::process::Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
            .map(|o| {
                let comm = String::from_utf8_lossy(&o.stdout);
                let comm = comm.trim();
                comm.to_lowercase().contains("chrom")
                    || std::path::Path::new(comm)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(exe_name_is_chromium)
            })
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .to_lowercase()
                    .contains("chrome")
            })
            .unwrap_or(false)
    }
}

/// Send SIGTERM to a process by PID (Unix) or graceful-terminate (Windows).
pub fn kill_process_graceful(pid: u32) {
    if pid <= 1 {
        return;
    }
    #[cfg(unix)]
    if pid > i32::MAX as u32 {
        return;
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, libc::SIGTERM);
    }
    #[cfg(windows)]
    {
        // Windows has no SIGTERM. /T kills the process tree, without /F
        // it's a graceful request (WM_CLOSE to console apps).
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T"])
            .output();
    }
}

/// Send SIGKILL to a process by PID (Unix) or force-terminate (Windows).
pub fn kill_process_force(pid: u32) {
    if pid <= 1 {
        return;
    }
    #[cfg(unix)]
    if pid > i32::MAX as u32 {
        return;
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output();
    }
}

/// Shut down a child process gracefully: SIGTERM first (Unix), then
/// SIGKILL after a grace period. On Windows, TerminateProcess directly.
///
/// Owned browsers are spawned as their own process group
/// (`isolate_owned_child`): a wrapper launcher (AppImage AppRun, a shell
/// script) forks the real browser, so signalling only `child.id()` would
/// leave the browser running after `stop`. Signal the whole group, and keep
/// the direct kill as a fallback for any child that was not isolated.
pub fn shutdown_child(child: &mut Child) {
    finish_child_shutdown(child, false);
}

/// After Browser.close, wait before signalling: Chrome needs its child
/// storage services alive until the browser has flushed and exited.
pub(crate) fn finish_child_shutdown(child: &mut Child, close_requested: bool) {
    #[cfg(unix)]
    {
        let pgid = (child.id() <= i32::MAX as u32).then(|| child.id() as i32);
        if let Some(pgid) = pgid.filter(|_| !close_requested) {
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
        }
        // Wait for the launcher AND the browser it forked. try_wait reaps
        // the leader so its zombie cannot keep the group looking alive.
        // Fast-poll (20ms) first so clean exits return promptly (~20-60ms),
        // then 100ms up to ~3s total.
        for attempt in 0..38 {
            let child_done = child.try_wait().is_ok_and(|s| s.is_some());
            let group_done = pgid.is_none_or(|g| !process_group_alive(g));
            if child_done && group_done {
                break;
            }
            let wait_ms = if attempt < 10 { 20 } else { 100 };
            std::thread::sleep(Duration::from_millis(wait_ms));
        }
        if let Some(pgid) = pgid {
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    #[cfg(windows)]
    {
        if close_requested {
            for _ in 0..30 {
                if child.try_wait().is_ok_and(|s| s.is_some()) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        // Windows: no graceful signal. TerminateProcess is the only option.
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Validate the browser process reported by CDP against our owned tree before
/// closing it. A recycled/debug-port race must not close a borrowed browser.
/// `user_data_dir` is the profile the owned browser was launched on.
pub(crate) fn owns_browser_process(
    child: u32,
    browser: u32,
    user_data_dir: &std::path::Path,
) -> bool {
    #[cfg(unix)]
    {
        if !(child > 1 && child <= i32::MAX as u32 && browser > 1 && browser <= i32::MAX as u32) {
            return false;
        }
        if unsafe { libc::getpgid(browser as i32) == child as i32 } {
            return true;
        }
        #[cfg(target_os = "linux")]
        {
            namespaced_pid_owned(child, browser, user_data_dir)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = user_data_dir;
            false
        }
    }
    #[cfg(windows)]
    {
        let _ = (child, user_data_dir);
        windows_job::owns_browser_process(browser)
    }
}

/// Flatpak runs the browser inside bubblewrap's own pid namespace, so CDP
/// reports the browser's pid as seen in the sandbox (2 under Flatpak) — on
/// the host that number is an unrelated process. Accept it only when a
/// process we launched is namespaced and carries exactly that pid in its
/// innermost namespace (`NSpid:` lists outermost first). "We launched" is
/// our owned group or, because Flatpak moves bwrap into a group of its own
/// when a wrapper script starts it, our process tree — the same subtree the
/// launch gate requires to hold the debug endpoint. The process must also run
/// on our `--user-data-dir`: a sandbox numbers its own processes from 1, so
/// the bare number could name any namespaced process we started (the
/// sandbox's init, a wrapper) rather than the browser.
#[cfg(target_os = "linux")]
fn namespaced_pid_owned(child: u32, ns_pid: u32, user_data_dir: &std::path::Path) -> bool {
    let needle = format!("--user-data-dir={}", user_data_dir.display()).into_bytes();
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return false;
    };
    procs.flatten().any(|entry| {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            return false;
        };
        // The NSpid match is cheap and rare, so it filters before any walk.
        pid > 1
            && std::fs::read_to_string(format!("/proc/{pid}/status"))
                .ok()
                .and_then(|status| {
                    let ids: Vec<u32> = status
                        .lines()
                        .find_map(|l| l.strip_prefix("NSpid:"))?
                        .split_whitespace()
                        .filter_map(|v| v.parse().ok())
                        .collect();
                    // One entry = our own namespace: the direct check covers it.
                    (ids.len() > 1).then(|| ids[ids.len() - 1])
                })
                == Some(ns_pid)
            && std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|cmdline| cmdline_has_token(&cmdline, &needle))
            && (unsafe { libc::getpgid(pid) } == child as i32
                || pid_within_process_tree(pid as u32, child))
    })
}

/// `needle` as a whole argument. Chromium rewrites its argv into one
/// space-joined string (see `browser::discover::looks_like_chromium`), so a
/// space separates arguments as well as the kernel's NUL.
#[cfg(target_os = "linux")]
pub(crate) fn cmdline_has_token(cmdline: &[u8], needle: &[u8]) -> bool {
    let sep = |b: Option<&u8>| matches!(b, None | Some(0) | Some(b' '));
    cmdline
        .windows(needle.len())
        .enumerate()
        .any(|(at, window)| {
            window == needle
                && (at == 0 || sep(cmdline.get(at - 1)))
                && sep(cmdline.get(at + needle.len()))
        })
}

/// True when `pid` is `root` or a direct/indirect child of it, walking
/// /proc's parent links. Bounded so a corrupt or racing chain cannot loop;
/// an unreadable parent fails closed.
#[cfg(target_os = "linux")]
pub(crate) fn pid_within_process_tree(mut pid: u32, root: u32) -> bool {
    // Real launch chains are short (AppRun → wrapper → browser → helper;
    // Flatpak: export → bwrap → sandbox init → browser). A deeper chain is
    // not evidence of ownership.
    for _ in 0..64 {
        if pid == root {
            return true;
        }
        if pid <= 1 {
            return false;
        }
        pid = proc_ppid(pid);
    }
    false
}

/// Parent pid of a process (0 when /proc is unreadable or unparseable).
#[cfg(target_os = "linux")]
fn proc_ppid(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    // Format: pid (comm) state ppid ... — comm can contain spaces/parens,
    // so parse after the last ')'.
    stat.rsplit(')')
        .next()
        .and_then(|rest| rest.split_whitespace().nth(1))
        .and_then(|p| p.parse().ok())
        .unwrap_or(0)
}

/// Force-kill an owned browser's whole process group without a graceful
/// wait. Used on launch-failure paths, where a forked launcher would
/// otherwise leave the real browser running.
pub fn kill_child_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        if child.id() <= i32::MAX as u32 {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    #[cfg(windows)]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Put an owned browser launch into its own process group so shutdown can
/// signal the whole tree. A launcher that forks instead of exec'ing (an
/// AppImage's AppRun script, a shell wrapper) keeps the real browser outside
/// `child.id()`; the group still reaches it. No-op on Windows — the
/// process-lifetime kernel job already owns browser descendants.
pub fn isolate_owned_child(cmd: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        let _ = cmd;
    }
}

/// Spawn a helper this process owns for its whole life (the virtual display
/// and its window manager) in its own process group, SIGKILLed by the kernel
/// when this process dies, whatever kills it.
///
/// Both halves are needed. Out of our group, the terminal's Ctrl-C to the
/// foreground job no longer kills Xvfb while bladebro is still closing the
/// browser (Chrome lost its display first, so the graceful close that lets it
/// flush storage never happened). But out of our group a SIGKILL to it
/// (`timeout -s KILL`, a harness's killpg, a cancelled CI job) no longer
/// reaches the helper either, and nothing of ours runs to stop it:
/// PR_SET_PDEATHSIG covers that.
///
/// The parent-death signal fires when the THREAD that forked the child exits,
/// not the process: a child spawned from a tokio worker or blocking-pool
/// thread is killed when the runtime retires that thread. Every such child is
/// therefore spawned by one dedicated thread that is never asked to stop: it
/// ends only with the process.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn spawn_tied_to_process(
    mut cmd: std::process::Command,
) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    use std::sync::mpsc;
    type Job = (
        std::process::Command,
        mpsc::SyncSender<std::io::Result<Child>>,
    );
    // Never dropped (a static): the spawner's receive loop never ends.
    static SPAWNER: std::sync::Mutex<Option<mpsc::Sender<Job>>> = std::sync::Mutex::new(None);

    let parent = std::process::id() as libc::pid_t;
    cmd.process_group(0);
    // SAFETY: prctl(2) and getppid(2) are async-signal-safe; the closure
    // touches nothing but its copied pid.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // We died between fork and prctl: the signal is already missed
            // and the child was reparented. Do not exec an orphan.
            if libc::getppid() != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
    let (reply, result) = mpsc::sync_channel(1);
    {
        let mut spawner = SPAWNER.lock().unwrap_or_else(|e| e.into_inner());
        if spawner.is_none() {
            let (jobs, queue) = mpsc::channel::<Job>();
            std::thread::Builder::new()
                .name("bladebro-spawner".into())
                .spawn(move || {
                    for (mut cmd, reply) in queue {
                        let _ = reply.send(cmd.spawn());
                    }
                })?;
            *spawner = Some(jobs);
        }
        if let Some(jobs) = spawner.as_ref() {
            jobs.send((cmd, reply))
                .map_err(|_| std::io::Error::other("bladebro spawner thread is gone"))?;
        }
    }
    result
        .recv()
        .map_err(|_| std::io::Error::other("bladebro spawner thread is gone"))?
}

/// Termination signals for a process that owns its browser in-process (the
/// one-shot CLI, `probe`/`targets`/`audit`): SIGTERM, SIGINT and SIGHUP on
/// Unix, Ctrl+C on Windows — the set the MCP server shuts down on. Without
/// a handler the default action ended bladebro without ever closing the
/// browser, which runs in its own process group (`isolate_owned_child`): a
/// `timeout` SIGTERM orphaned it and Xvfb, and a Ctrl-C to the job's group
/// took Xvfb down with bladebro and left Chrome to die on losing its display,
/// unflushed (or orphaned it where there is no Xvfb).
///
/// Listening starts in [`TerminationSignal::listen`]. From then on these
/// signals no longer end the process by themselves, and one that arrives
/// before [`TerminationSignal::recv`] is awaited (mid-launch, say) is kept.
/// One that ends the command still ends the process, once the browser is
/// closed: [`reraise_termination_signal`].
///
/// A signal the process inherited as ignored stays ignored and is not
/// listened for: `nohup` hands down SIGHUP that way, and a non-interactive
/// shell's `cmd &` does the same for SIGINT. Installing a handler would
/// replace SIG_IGN, and such a run would then be aborted by a hangup or an
/// interrupt it was started to survive.
pub struct TerminationSignal {
    #[cfg(unix)]
    streams: Vec<(libc::c_int, tokio::signal::unix::Signal)>,
    #[cfg(windows)]
    ctrl_c: Option<tokio::signal::windows::CtrlC>,
}

impl TerminationSignal {
    /// Start listening. Must run inside the tokio runtime. A signal whose
    /// handler cannot be installed keeps its default action.
    pub fn listen() -> Self {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Self {
                streams: [libc::SIGTERM, libc::SIGINT, libc::SIGHUP]
                    .into_iter()
                    .filter(|&sig| !signal_ignored(sig))
                    .filter_map(|sig| Some((sig, signal(SignalKind::from_raw(sig)).ok()?)))
                    .collect(),
            }
        }
        #[cfg(windows)]
        {
            Self {
                ctrl_c: tokio::signal::windows::ctrl_c().ok(),
            }
        }
    }

    /// Resolves once a termination signal has arrived since `listen` (at
    /// once if one already did), and records which one for
    /// [`reraise_termination_signal`] and [`termination_requested`].
    pub async fn recv(&mut self) {
        if termination_requested() {
            return;
        }
        #[cfg(unix)]
        {
            let streams = &mut self.streams;
            let sig = std::future::poll_fn(|cx| {
                for (sig, stream) in streams.iter_mut() {
                    if stream.poll_recv(cx).is_ready() {
                        return std::task::Poll::Ready(*sig);
                    }
                }
                std::task::Poll::Pending
            })
            .await;
            TERMINATED_BY.store(sig, Ordering::SeqCst);
        }
        #[cfg(windows)]
        {
            match &mut self.ctrl_c {
                Some(ctrl_c) => {
                    ctrl_c.recv().await;
                    TERMINATED_BY.store(libc::SIGINT, Ordering::SeqCst);
                }
                None => std::future::pending().await,
            }
        }
    }

    /// Await `launch` to the end while listening. A launch is not safe to
    /// drop half-way (the real lane polls a bare `Child`), so a signal that
    /// lands meanwhile is recorded: the launch stops starting fresh browsers
    /// for its retries and GL stages ([`termination_requested`]), the
    /// [`interruptible`](Self::interruptible) run that follows fails at once,
    /// and a launch that fails anyway still ends in death by the signal.
    pub async fn during_launch<T>(&mut self, launch: impl std::future::Future<Output = T>) -> T {
        let mut launch = std::pin::pin!(launch);
        tokio::select! {
            biased;
            out = &mut launch => return out,
            _ = self.recv() => {}
        }
        launch.await
    }

    /// Run `work` unless a termination signal arrives first (or already
    /// arrived since `listen`): `work` is then dropped and the command fails
    /// as interrupted. Closing the browser, then dying of the signal
    /// ([`reraise_termination_signal`]), stays with the caller.
    pub async fn interruptible<T>(
        &mut self,
        work: impl std::future::Future<Output = crate::error::Result<T>>,
    ) -> crate::error::Result<T> {
        tokio::select! {
            biased;
            _ = self.recv() => Err(crate::error::BladeError::Other(
                "interrupted by a termination signal before the command finished (outcome unverified)".into(),
            )),
            result = work => result,
        }
    }
}

/// The termination signal a [`TerminationSignal`] received (0: none yet).
/// Process-wide, like the signal: the final exit reads it.
static TERMINATED_BY: AtomicI32 = AtomicI32::new(0);

/// True once a [`TerminationSignal`] received a termination signal: the
/// command is over, so a launch still in flight stops retrying — another
/// browser would only be started to be closed again.
pub fn termination_requested() -> bool {
    TERMINATED_BY.load(Ordering::SeqCst) != 0
}

/// Once the browser of a command a termination signal interrupted is closed,
/// end the process the way that signal would have: reset it to its default
/// action and raise it. A shell tells by death-by-signal, not by an exit
/// code, that its own job was interrupted: bash went on with a `for` loop of
/// one-shot commands after Ctrl-C because the interrupted child exited 1, as
/// if it had handled the signal. Returns `None` when no signal interrupted
/// the command, and always on Windows, which keeps its exit code; otherwise
/// `128 + signal`, the shell's code for that death, should the raise not end
/// the process.
pub fn reraise_termination_signal() -> Option<i32> {
    #[cfg(unix)]
    {
        let sig = TERMINATED_BY.load(Ordering::SeqCst);
        if sig == 0 {
            return None;
        }
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        // SAFETY: `sig` is one of the catchable signals `listen` registered;
        // `set` is zero-initialised, then set up by sigemptyset(3).
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, sig);
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
            libc::raise(sig);
        }
        Some(128 + sig)
    }
    #[cfg(windows)]
    {
        None
    }
}

/// True when `sig`'s current disposition is SIG_IGN (read-only query).
#[cfg(unix)]
fn signal_ignored(sig: libc::c_int) -> bool {
    // SAFETY: a null new action makes sigaction(2) only report the current
    // one into `current`, a valid, zero-initialised struct.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(sig, std::ptr::null(), &mut current) == 0
            && current.sa_sigaction == libc::SIG_IGN
    }
}

/// True while any process in `pgid` exists (EPERM means it exists but is not
/// ours; for an owned group that still counts as alive).
#[cfg(unix)]
fn process_group_alive(pgid: i32) -> bool {
    if pgid <= 1 {
        return false;
    }
    unsafe {
        libc::kill(-pgid, 0) == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

/// True when the binary backing this process was replaced on disk while the
/// process kept running (self-update, or the rename-swap used when a live
/// process holds the file). The process is serving old code; only a restart
/// picks up the new build.
///
/// Two Linux tells: `/proc/self/exe` is ` (deleted)` (the old image was
/// unlinked), or it no longer resolves to the same file the host invoked
/// (`argv[0]` — a rename-swap that kept the old image under another name).
/// Both sides must resolve for the second check; otherwise stay quiet rather
/// than guess. Elsewhere there is no portable signal and this answers false.
pub fn stale_binary() -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::path::{Path, PathBuf};
        let exe = match std::fs::read_link("/proc/self/exe") {
            Ok(p) => p,
            Err(_) => return false,
        };
        if exe.to_string_lossy().ends_with(" (deleted)") {
            return true;
        }
        let resolve = |p: &Path| -> Option<PathBuf> {
            if p.components().count() > 1 {
                std::fs::canonicalize(p).ok()
            } else {
                // Bare name: resolve via PATH the way the host's shell would.
                std::env::var_os("PATH").and_then(|path| {
                    std::env::split_paths(&path)
                        .map(|d| d.join(p))
                        .find(|c| c.exists())
                        .and_then(|c| std::fs::canonicalize(c).ok())
                })
            }
        };
        let argv0 = std::env::args_os().next().map(PathBuf::from);
        match (
            argv0.as_deref().and_then(resolve),
            std::fs::canonicalize(&exe).ok(),
        ) {
            (Some(invoked), Some(running)) => invoked != running,
            _ => false,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        false
    }
}

/// Available free disk bytes for the filesystem containing `path`.
/// Zero-subprocess native implementation: `statvfs` on Unix,
/// `GetDiskFreeSpaceExW` on Windows.
pub fn available_disk_bytes(path: &std::path::Path) -> Option<u64> {
    // Walk up until an existing directory is found (callers may pass a file
    // path or a directory not yet created).
    let mut probe = path;
    while !probe.exists() {
        match probe.parent() {
            Some(p) if p != probe => probe = p,
            _ => return None,
        }
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(probe.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c_path.as_ptr(), &mut st) } != 0 {
            return None;
        }
        let frsize = if st.f_frsize > 0 {
            st.f_frsize as u64
        } else {
            st.f_bsize as u64
        };
        (st.f_bavail as u64).checked_mul(frsize)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                directory_name: *const u16,
                free_bytes_available_to_caller: *mut u64,
                total_number_of_bytes: *mut u64,
                total_number_of_free_bytes: *mut u64,
            ) -> i32;
        }
        let mut wide: Vec<u16> = probe.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut avail = 0u64;
        let mut total = 0u64;
        let mut free = 0u64;
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
        if ok != 0 {
            Some(avail)
        } else {
            None
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = probe;
        None
    }
}

/// Enable ANSI/VT escape processing on Windows consoles once per process.
/// No-op on Unix (terminals speak ANSI natively).
pub fn enable_virtual_terminal() {
    #[cfg(windows)]
    {
        use std::sync::OnceLock;
        static INIT: OnceLock<()> = OnceLock::new();
        INIT.get_or_init(|| {
            #[link(name = "kernel32")]
            extern "system" {
                fn GetStdHandle(n_std_handle: u32) -> *mut std::ffi::c_void;
                fn GetConsoleMode(handle: *mut std::ffi::c_void, mode: *mut u32) -> i32;
                fn SetConsoleMode(handle: *mut std::ffi::c_void, mode: u32) -> i32;
            }
            const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
            for std_id in [(-11i32) as u32, (-12i32) as u32] {
                let handle = unsafe { GetStdHandle(std_id) };
                if !handle.is_null() && handle != (-1isize) as *mut std::ffi::c_void {
                    let mut mode = 0u32;
                    if unsafe { GetConsoleMode(handle, &mut mode) } != 0 {
                        let _ = unsafe {
                            SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING)
                        };
                    }
                }
            }
        });
    }
}

/// Detect the current terminal width in columns, if attached to a TTY.
pub fn terminal_width() -> Option<usize> {
    #[cfg(unix)]
    {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        #[cfg(target_os = "android")]
        let req = libc::TIOCGWINSZ as libc::c_int;
        #[cfg(not(target_os = "android"))]
        let req = libc::TIOCGWINSZ;
        for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
            if unsafe { libc::ioctl(fd, req, &mut ws) } == 0 && ws.ws_col > 0 {
                return Some(ws.ws_col as usize);
            }
        }
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct Coord {
            x: i16,
            y: i16,
        }
        #[repr(C)]
        #[derive(Default)]
        struct SmallRect {
            left: i16,
            top: i16,
            right: i16,
            bottom: i16,
        }
        #[repr(C)]
        #[derive(Default)]
        struct ConsoleScreenBufferInfo {
            size: Coord,
            cursor_position: Coord,
            attributes: u16,
            window: SmallRect,
            max_window_size: Coord,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetStdHandle(n_std_handle: u32) -> *mut std::ffi::c_void;
            fn GetConsoleScreenBufferInfo(
                handle: *mut std::ffi::c_void,
                info: *mut ConsoleScreenBufferInfo,
            ) -> i32;
        }
        for std_id in [(-11i32) as u32, (-12i32) as u32] {
            let handle = unsafe { GetStdHandle(std_id) };
            if !handle.is_null() && handle != (-1isize) as *mut std::ffi::c_void {
                let mut info = ConsoleScreenBufferInfo::default();
                if unsafe { GetConsoleScreenBufferInfo(handle, &mut info) } != 0 {
                    let cols = info.window.right - info.window.left + 1;
                    if cols > 0 {
                        return Some(cols as usize);
                    }
                }
            }
        }
    }
    std::env::var("COLUMNS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&w| w > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[cfg(unix)]
    #[test]
    fn requested_browser_close_preserves_pending_storage_flush() {
        use std::os::unix::process::CommandExt;
        let marker = std::env::temp_dir().join(format!(
            "blade-flush-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "trap 'exit 23' TERM; sleep 0.15; printf flushed > \"$BLADE_TEST_FLUSH\"",
            ])
            .env("BLADE_TEST_FLUSH", &marker)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let profile = std::path::Path::new("/unused/sess-1");
        assert!(owns_browser_process(child.id(), child.id(), profile));
        assert!(!owns_browser_process(
            child.id(),
            std::process::id(),
            profile
        ));
        finish_child_shutdown(&mut child, true);
        let flushed = std::fs::read_to_string(&marker).ok();
        let _ = std::fs::remove_file(marker);
        assert_eq!(
            flushed.as_deref(),
            Some("flushed"),
            "a requested close must finish its storage flush before the group is signalled"
        );
    }

    /// The parent-death signal fires when the thread that forked the child
    /// exits. A tied helper must therefore outlive the (tokio worker, blocking
    /// pool) thread that asked for it, and must be out of our process group.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn tied_helper_outlives_the_thread_that_spawned_it_in_its_own_group() {
        let mut child = std::thread::spawn(|| {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("30");
            spawn_tied_to_process(cmd).unwrap()
        })
        .join()
        .unwrap();
        // The asking thread is gone; a signal tied to it lands at once.
        std::thread::sleep(Duration::from_millis(300));
        let alive = child.try_wait().unwrap().is_none();
        let pgid = unsafe { libc::getpgid(child.id() as libc::pid_t) };
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            alive,
            "the helper died with the thread that asked for it, not with the process"
        );
        assert_eq!(
            pgid,
            child.id() as libc::pid_t,
            "helper not in its own group"
        );
    }

    /// Flatpak runs the browser inside bubblewrap's own pid namespace, so CDP's
    /// SystemInfo.getProcessInfo reports the sandbox pid (2 under Flatpak),
    /// which names an unrelated host process. The ownership check must map it
    /// back to the namespaced process in the group we spawned, or graceful
    /// Browser.close is skipped and the storage flush is lost — and only to a
    /// process running on our own profile, not any namespaced process of ours
    /// that happens to carry that number.
    #[cfg(target_os = "linux")]
    #[test]
    fn browser_pid_reported_from_a_sandbox_pid_namespace_is_owned() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        // `unshare --fork` mirrors bwrap's layout: launcher → namespace init
        // (pid 1) → the "browser" (pid 2 inside the namespace), a long-lived
        // shell whose own argv carries the profile flag.
        let profile = std::env::temp_dir().join(format!("blade-ns-{}/sess-1", std::process::id()));
        let flag = format!("--user-data-dir={}", profile.display());
        let spawned = Command::new("unshare")
            .args(["--user", "--map-root-user", "--pid", "--fork"])
            .args([
                "sh",
                "-c",
                "sh -c 'while :; do sleep 0.2; done' browser \"$1\" & echo $!; wait",
                "sandbox",
                &flag,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        let Ok(mut sandbox) = spawned else {
            eprintln!("unshare unavailable; skipping pid-namespace ownership test");
            return;
        };
        let mut line = String::new();
        let _ = BufReader::new(sandbox.stdout.take().expect("sandbox stdout")).read_line(&mut line);
        let Ok(ns_pid) = line.trim().parse::<u32>() else {
            // Unprivileged user namespaces are disabled here (e.g. Ubuntu's
            // AppArmor restriction on CI runners).
            shutdown_child(&mut sandbox);
            eprintln!("unprivileged pid namespaces unavailable; skipping");
            return;
        };
        let mut unrelated = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn unrelated process");

        let owned = owns_browser_process(sandbox.id(), ns_pid, &profile);
        let foreign = owns_browser_process(unrelated.id(), ns_pid, &profile);
        let other_profile =
            owns_browser_process(sandbox.id(), ns_pid, &profile.with_file_name("sess-2"));
        shutdown_child(&mut sandbox);
        shutdown_child(&mut unrelated);

        assert!(
            owned,
            "the sandbox pid {ns_pid} reported by CDP belongs to the namespaced browser we spawned"
        );
        assert!(
            !foreign,
            "a namespaced pid outside the spawned process group must not count as ours"
        );
        assert!(
            !other_profile,
            "a namespaced process of ours that does not run on our profile is not the browser"
        );
    }

    /// A forking launcher (a shell wrapper around a Flatpak export) leads our
    /// group, but Flatpak moves bwrap into a process group of its own
    /// (measured: wrapper pgid N, bwrap and the browser pgid N+1). The
    /// browser is still in the process tree we spawned — the same proof the
    /// launch gate accepts — so its sandbox pid must still count as ours.
    #[cfg(target_os = "linux")]
    #[test]
    fn sandbox_pid_in_a_regrouped_descendant_of_the_launcher_is_owned() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        // setsid regroups the namespace launcher while it stays the wrapper's
        // child; both shells report a pid so the test can clean up and check.
        let profile = std::env::temp_dir().join(format!("blade-ns-wrap-{}", std::process::id()));
        let flag = format!("--user-data-dir={}", profile.display());
        let script = "setsid unshare --user --map-root-user --pid --fork \
                      sh -c 'sh -c \"while :; do sleep 0.2; done\" browser \"$1\" & echo ns $!; wait' \
                      sandbox \"$1\" & echo host $!; wait";
        let Ok(mut wrapper) = Command::new("sh")
            .args(["-c", script, "wrapper", &flag])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
        else {
            eprintln!("sh unavailable; skipping regrouped-launcher ownership test");
            return;
        };
        let (mut ns_pid, mut host_pid) = (None, None);
        let mut lines = BufReader::new(wrapper.stdout.take().expect("wrapper stdout")).lines();
        for line in lines.by_ref().take(2).map_while(|l| l.ok()) {
            match line.split_once(' ') {
                Some(("ns", pid)) => ns_pid = pid.trim().parse::<u32>().ok(),
                Some(("host", pid)) => host_pid = pid.trim().parse::<i32>().ok(),
                _ => {}
            }
        }
        let cleanup = |wrapper: &mut Child| {
            if let Some(group) = host_pid.filter(|p| *p > 1) {
                unsafe {
                    libc::kill(-group, libc::SIGKILL);
                }
            }
            shutdown_child(wrapper);
        };
        let Some(ns_pid) = ns_pid else {
            cleanup(&mut wrapper);
            eprintln!("unprivileged pid namespaces or setsid unavailable; skipping");
            return;
        };

        let mut unrelated = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn unrelated process");

        let owned = owns_browser_process(wrapper.id(), ns_pid, &profile);
        let foreign = owns_browser_process(unrelated.id(), ns_pid, &profile);
        cleanup(&mut wrapper);
        shutdown_child(&mut unrelated);

        assert!(
            owned,
            "a namespaced browser regrouped below our launcher is still ours"
        );
        assert!(
            !foreign,
            "a launcher that did not start the namespaced browser must not claim it"
        );
    }

    #[test]
    fn stale_binary_is_false_for_a_normally_launched_process() {
        // The test process runs from the path that invoked it — the check must
        // not fire (a false positive would nag every user after any unrelated
        // file shuffle). The true cases are live-verified: a rename-swap or
        // unlink under a running MCP produces the advisory exactly once.
        assert!(
            !stale_binary(),
            "false positive in the ordinary launch case"
        );
    }

    fn env_of<'a>(map: &'a HashMap<&'a str, &'a str>) -> impl Fn(&str) -> Option<String> + 'a {
        move |k: &str| map.get(k).map(|v| v.to_string())
    }

    #[test]
    fn blade_home_wins_unconditionally() {
        let home = std::path::Path::new("/home/u");
        let mut env = HashMap::new();
        env.insert("BLADE_HOME", "/custom/blade");
        env.insert("XDG_STATE_HOME", "/xdg");
        // Even with legacy state present, an explicit override must win.
        assert_eq!(
            resolve_blade_dir(home, &env_of(&env), true, true),
            std::path::PathBuf::from("/custom/blade")
        );
    }

    #[cfg(unix)]
    #[test]
    fn xdg_state_home_is_second() {
        let home = std::path::Path::new("/home/u");
        let mut env = HashMap::new();
        env.insert("XDG_STATE_HOME", "/xdg/state");
        assert_eq!(
            resolve_blade_dir(home, &env_of(&env), false, false),
            std::path::PathBuf::from("/xdg/state/blade")
        );
    }

    #[cfg(unix)]
    #[test]
    fn local_state_default_for_fresh_installs() {
        let home = std::path::Path::new("/home/u");
        let empty: HashMap<&str, &str> = HashMap::new();
        // A modern home (.local/state creatable) gets the XDG-style default.
        assert_eq!(
            resolve_blade_dir(home, &env_of(&empty), false, true),
            std::path::PathBuf::from("/home/u/.local/state/blade")
        );
    }

    #[test]
    fn legacy_dir_with_state_wins_over_new_default() {
        let home = std::path::Path::new("/home/u");
        let empty: HashMap<&str, &str> = HashMap::new();
        // An existing ~/.blade install must not be silently split: the
        // migration-free fallback keeps the legacy dir.
        assert_eq!(
            resolve_blade_dir(home, &env_of(&empty), true, true),
            std::path::PathBuf::from("/home/u/.blade")
        );
    }

    #[test]
    fn minimal_home_falls_back_to_legacy_and_ignores_empty_env() {
        let home = std::path::Path::new("/home/u");
        let mut env = HashMap::new();
        // Empty overrides count as unset.
        env.insert("BLADE_HOME", "");
        env.insert("XDG_STATE_HOME", "");
        // No .local anywhere: fall all the way back to the legacy default.
        assert_eq!(
            resolve_blade_dir(home, &env_of(&env), false, false),
            std::path::PathBuf::from("/home/u/.blade")
        );
        // And with legacy state present it stays put either way.
        assert_eq!(
            resolve_blade_dir(home, &env_of(&env), true, true),
            std::path::PathBuf::from("/home/u/.blade")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_keeps_legacy_dir_unless_blade_home() {
        let home = std::path::Path::new("C:\\Users\\u");
        let env = HashMap::new();
        // XDG flags must not move the data dir on Windows.
        assert_eq!(
            resolve_blade_dir(home, &env_of(&env), false, true),
            std::path::PathBuf::from("C:\\Users\\u\\.blade")
        );
        let mut over = HashMap::new();
        over.insert("BLADE_HOME", "D:\\blade");
        assert_eq!(
            resolve_blade_dir(home, &env_of(&over), false, true),
            std::path::PathBuf::from("D:\\blade")
        );
    }
}

#[cfg(test)]
mod write_path_tests {
    use super::*;

    /// Windows `canonicalize` returns `\\?\`-prefixed verbatim paths; the
    /// spelling normalizer must strip the prefix (and re-form UNC paths) or
    /// every string check downstream would miss. Pure string logic — runs on
    /// every platform.
    #[test]
    fn plain_spelling_strips_windows_verbatim_prefixes() {
        assert_eq!(
            plain_spelling(std::path::Path::new(r"\\?\C:\Windows\System32")),
            "C:/Windows/System32"
        );
        assert_eq!(
            plain_spelling(std::path::Path::new(r"\\?\UNC\srv\share\x")),
            "//srv/share/x"
        );
        assert_eq!(
            plain_spelling(std::path::Path::new("/etc/passwd")),
            "/etc/passwd"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_path_resolves_symlinked_ancestors() {
        let dir = std::env::temp_dir().join(format!("blade-vwp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("drop");
        std::os::unix::fs::symlink("/etc", &link).unwrap();
        // Spelled through the symlink, this resolves into /etc — blocked.
        // The pre-fix check only saw the harmless-looking spelling.
        assert!(validate_write_path(&link.join("bladebro-test")).is_err());
        // A plain path under the same dir still passes.
        assert!(validate_write_path(&dir.join("ok.txt")).is_ok());
        // The platform's REAL spelling of a blocked directory is blocked
        // too: on macOS /etc is a symlink to /private/etc, so a check that
        // only knew the literal spelling let this through (CI red,
        // 2026-09-29).
        let real_etc = std::fs::canonicalize("/etc").expect("canonicalize /etc");
        assert!(validate_write_path(&real_etc.join("bladebro-test")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod security_hardening_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn write_path_blocks_toolchain_config_sinks() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/tester".into());
        for p in [
            format!("{home}/.npmrc"),
            "/tmp/proj/.npmrc".to_string(),
            "/tmp/proj/.git/config".to_string(),
            format!("{home}/.cargo/config.toml"),
            format!("{home}/.m2/settings.xml"),
            "/tmp/proj/.env.local".to_string(),
            "/tmp/proj/.env".to_string(),
            format!("{home}/.condarc"),
        ] {
            assert!(
                validate_write_path(std::path::Path::new(&p)).is_err(),
                "{p} must be blocked"
            );
        }
        for p in ["/tmp/report.pdf", "/tmp/sub/dir/notes.txt"] {
            assert!(
                validate_write_path(std::path::Path::new(p)).is_ok(),
                "{p} should pass"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn upload_guard_checks_the_spelled_path_as_well_as_the_resolved_one() {
        // NixOS: /etc/hostname is a symlink to /nix/store/…-hostname. The
        // resolved path lies outside every blocked dir; the spelling does not.
        assert_eq!(
            upload_system_prefix("/etc/hostname", "/nix/store/abc-hostname"),
            Some("/etc")
        );
        // A harmless spelling that resolves into a system dir stays refused.
        assert_eq!(
            upload_system_prefix("/home/u/notes.txt", "/etc/shadow"),
            Some("/etc")
        );
        assert_eq!(
            upload_system_prefix("/home/u/report.pdf", "/home/u/report.pdf"),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn upload_path_blocks_credentials_and_data_dir_but_allows_artifacts() {
        let base = std::env::temp_dir().join(format!("blade-upload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let data = base.join("blade");
        let artifacts = data.join("artifacts");
        std::fs::create_dir_all(&artifacts).unwrap();
        let ok_file = artifacts.join("shot.png");
        std::fs::write(&ok_file, b"x").unwrap();
        let secret = data.join("logins.json");
        std::fs::write(&secret, b"[]").unwrap();
        let sessions = data.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let session = sessions.join("bank.json");
        std::fs::write(&session, b"{}").unwrap();
        let docs = base.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        let doc = docs.join("report.pdf");
        std::fs::write(&doc, b"%PDF").unwrap();
        let sshdir = base.join(".ssh");
        std::fs::create_dir_all(&sshdir).unwrap();
        let key = sshdir.join("id_rsa");
        std::fs::write(&key, b"-----BEGIN").unwrap();

        // Sanctioned zone + ordinary documents pass.
        assert!(validate_upload_path_at(&ok_file, &data).is_ok());
        assert!(validate_upload_path_at(&doc, &data).is_ok());
        // Data-dir stores are refused; artifacts are the only exception.
        assert!(validate_upload_path_at(&secret, &data).is_err());
        assert!(validate_upload_path_at(&session, &data).is_err());
        // Credential locations are refused.
        assert!(validate_upload_path_at(&key, &data).is_err());
        // System dirs are refused when they exist.
        if std::path::Path::new("/etc/hostname").exists() {
            assert!(validate_upload_path_at(std::path::Path::new("/etc/hostname"), &data).is_err());
        }
        // A symlink resolves to its real target — a link to a credential
        // file is refused on the target's identity, not the spelling.
        let link = docs.join("innocent.txt");
        std::os::unix::fs::symlink(&key, &link).unwrap();
        assert!(validate_upload_path_at(&link, &data).is_err());
        // Relative + nonexistent are clean errors, not browser crashes.
        assert!(validate_upload_path_at(std::path::Path::new("relative.txt"), &data).is_err());
        assert!(validate_upload_path_at(&base.join("missing.txt"), &data).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn reharden_state_tree_tightens_owned_loose_state() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("blade-reharden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sessions")).unwrap();
        std::fs::create_dir_all(root.join("knowledge/domains")).unwrap();
        let sess = root.join("sessions/site.json");
        std::fs::write(&sess, b"{}").unwrap();
        let side = root.join("logins.json");
        std::fs::write(&side, b"[]").unwrap();
        let dom = root.join("knowledge/domains/x.com.json");
        std::fs::write(&dom, b"{}").unwrap();
        // Simulate a mode-stripped restore: everything 0755/0644.
        for (p, m) in [
            (root.clone(), 0o755),
            (root.join("sessions"), 0o755),
            (root.join("knowledge"), 0o755),
            (root.join("knowledge/domains"), 0o755),
            (sess.clone(), 0o644),
            (side.clone(), 0o644),
            (dom.clone(), 0o644),
        ] {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(m)).unwrap();
        }
        reharden_state_tree(&root);
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&root.join("sessions")), 0o700);
        assert_eq!(mode(&sess), 0o600);
        assert_eq!(mode(&side), 0o600);
        assert_eq!(mode(&dom), 0o600);
        // An executable is never de-execed (downloads can carry binaries).
        let dl = root.join("downloads");
        std::fs::create_dir_all(&dl).unwrap();
        let exe = dl.join("tool");
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        reharden_state_tree(&root);
        assert_eq!(mode(&exe), 0o755, "exec bit must survive rehardening");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn nofollow_reads_refuse_symlinked_sidecars() {
        let dir = std::env::temp_dir().join(format!("blade-nofollow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("attacker.json");
        std::fs::write(&victim, b"[\"injected\"]").unwrap();
        let link = dir.join("logins.json");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        assert!(
            read_file_nofollow(&link).is_err(),
            "a symlinked sidecar must be refused, not read through"
        );
        let real = dir.join("sessions.json");
        std::fs::write(&real, b"ok").unwrap();
        assert_eq!(read_file_nofollow(&real).unwrap(), b"ok");
        assert_eq!(
            read_file_nofollow(&dir.join("missing")).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn dir_ancestor_walk_rejects_writable_or_symlinked_paths() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("blade-anc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let safe = base.join("safe/target");
        std::fs::create_dir_all(&safe).unwrap();
        // Sticky /tmp + our own 0755 dirs pass.
        assert!(validate_dir_ancestors(&safe).is_ok());
        // A non-sticky world-writable ancestor refuses.
        let loose = base.join("loose");
        std::fs::create_dir_all(&loose).unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(validate_dir_ancestors(&loose.join("target")).is_err());
        // A user-planted (non-root) symlinked ancestor refuses.
        let link = base.join("link");
        std::os::unix::fs::symlink(&safe, &link).unwrap();
        assert!(validate_dir_ancestors(&link.join("deeper")).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn root_owned_system_symlinks_are_traversed() {
        use std::os::unix::fs::MetadataExt;
        // The OS's own redirects must not trip the walk: macOS routes
        // $TMPDIR through /var → private/var and /tmp → private/tmp;
        // merged-/usr Linux ships /bin → usr/bin. A local co-user cannot
        // create a root-owned symlink, so these are trusted, while the
        // user-owned plant case above still refuses.
        for probe in ["/var", "/tmp", "/bin"] {
            let path = std::path::Path::new(probe);
            let is_root_symlink = path
                .symlink_metadata()
                .map(|m| {
                    m.file_type().is_symlink()
                        && (m.uid() == 0 || (cfg!(target_os = "android") && m.uid() == 1000))
                })
                .unwrap_or(false);
            if is_root_symlink {
                assert!(
                    validate_dir_ancestors(&path.join("blade-ancestor-probe")).is_ok(),
                    "{probe} is a root-owned system symlink and must be traversed"
                );
            }
        }
        // The real temp chain — what BLADE_FRESH creation walks — must
        // pass on every OS (this walk is what failed on macOS CI).
        assert!(validate_dir_ancestors(&std::env::temp_dir().join("blade-ancestor-probe")).is_ok());
    }
}

#[cfg(test)]
mod persistence_reliability_tests {
    use super::*;

    /// A live process whose first /proc cmdline entry is `argv0` — with
    /// spaces, the shape Chromium leaves after rewriting its argv into one
    /// space-joined string (measured on Flatpak Chromium's browser process).
    /// `sh` + a blocking builtin: multi-call binaries (coreutils on NixOS)
    /// dispatch on argv[0] and would exit at once.
    /// spawn() returns once the child is inside execve, before the kernel
    /// has published its new argv: /proc/<pid>/cmdline reads empty for a
    /// moment, so wait for it.
    #[cfg(target_os = "linux")]
    fn process_with_argv0(argv0: &str) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        let child = std::process::Command::new("sh")
            .arg0(argv0)
            .args(["-c", "read -r _"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn sh");
        let cmdline = format!("/proc/{}/cmdline", child.id());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !std::fs::read(&cmdline).is_ok_and(|c| c.starts_with(argv0.as_bytes())) {
            assert!(std::time::Instant::now() < deadline, "argv never published");
            std::thread::sleep(Duration::from_millis(5));
        }
        child
    }

    #[test]
    fn chromium_family_is_recognised_in_both_cmdline_shapes() {
        let cases: &[(&[u8], bool)] = &[
            // Chromium's rewritten argv: one space-joined string + one NUL.
            (
                b"/app/chromium/chrome --enable-features=Foo --user-data-dir=/x/sess-1\0",
                true,
            ),
            (b"/opt/google/chrome/chrome --type=renderer --lang=en", true),
            // The kernel's normal NUL-separated form, incl. a spaced path.
            (b"/usr/lib/chromium/chromium\0--user-data-dir=/x\0", true),
            (b"/opt/My Apps/chrome\0--user-data-dir=/x\0", true),
            (b"/opt/brave.com/brave/brave\0", true),
            (b"/opt/microsoft/msedge/msedge\0", true),
            (b"/opt/vivaldi/vivaldi-bin\0", true),
            (b"/usr/bin/cat\0", false),
            (b"/opt/chrome-tools/notchrome --user-data-dir=/x\0", false),
            // A rewritten line whose last path component looks like a name.
            (b"/usr/bin/foo --dir=/srv/chrome stuff\0", false),
            (b"", false),
        ];
        for &(cmdline, expected) in cases {
            assert_eq!(
                cmdline_is_chromium(cmdline),
                expected,
                "{:?}",
                String::from_utf8_lossy(cmdline)
            );
        }
        for name in [
            "Google Chrome",
            "Brave Browser",
            "Microsoft Edge",
            "Chromium",
            "Google Chrome for Testing",
            "msedge.exe",
        ] {
            assert!(exe_name_is_chromium(name), "{name}");
        }
        assert!(!exe_name_is_chromium("Safari"));
        assert!(!exe_name_is_chromium("chromedriver"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rewritten_and_non_google_chromium_processes_are_recognised() {
        let cases = [
            (
                "/app/chromium/chrome --enable-features=Foo --user-data-dir=/x/sess-1",
                true,
            ),
            ("/opt/brave.com/brave/brave", true),
            ("/opt/microsoft/msedge/msedge --type=renderer", true),
            ("/usr/bin/cat", false),
            ("/opt/chrome-tools/notchrome --user-data-dir=/x", false),
        ];
        let mut seen = Vec::new();
        for (argv0, expected) in cases {
            let mut child = process_with_argv0(argv0);
            let observed = std::fs::read(format!("/proc/{}/cmdline", child.id()));
            seen.push((
                argv0,
                process_is_chrome(child.id()),
                expected,
                observed.map(|c| String::from_utf8_lossy(&c).into_owned()),
            ));
            let _ = child.kill();
            let _ = child.wait();
        }
        for (argv0, got, expected, observed) in seen {
            assert_eq!(
                got, expected,
                "process_is_chrome for argv0 {argv0:?} (read {observed:?})"
            );
        }
    }

    #[test]
    fn invalid_pids_are_never_process_groups() {
        assert!(!process_alive(0));
        assert!(!process_alive(u32::MAX));
        assert!(process_alive(std::process::id()));
    }
    #[test]
    fn private_atomic_write_replaces_complete_contents() {
        let dir = std::env::temp_dir().join(format!("blade-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("snapshot.json");
        secure_write_file(&path, b"old").unwrap();
        secure_write_file(&path, b"new-complete").unwrap();
        assert_eq!(
            secure_create_file(&path, b"other export")
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"new-complete");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "no temporary files left"
        );
        // Rename failure must preserve the existing destination and remove its temp.
        assert!(secure_write_file(&dir, b"cannot replace directory").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"new-complete");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn relative_exports_use_the_request_directory_only_during_dispatch() {
        let caller = std::env::temp_dir().join("a different directory");
        let relative = "work/report.pdf";
        CLI_CWD.sync_scope(Some(caller.clone()), || {
            assert_eq!(output_path(relative).unwrap(), caller.join(relative));
            let absolute = std::env::temp_dir().join("explicit.pdf");
            assert_eq!(output_path(absolute.to_str().unwrap()).unwrap(), absolute);
        });
        CLI_CWD.sync_scope(None, || assert!(output_path(relative).is_err()));
        assert_eq!(output_path(relative).unwrap(), PathBuf::from(relative));
    }

    #[cfg(unix)]
    #[test]
    fn private_directories_never_change_existing_ancestors() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("blade-private-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        secure_create_dir_all(&root.join("new/../other")).unwrap();
        let mode = |p| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(root.clone()), 0o755);
        assert_eq!(mode(root.join("new")), 0o700);
        assert_eq!(mode(root.join("other")), 0o700);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn path_under_prefix_matches_segment_boundaries_only() {
        assert!(path_under_prefix("/etc", "/etc"));
        assert!(path_under_prefix("/etc/passwd", "/etc"));
        assert!(!path_under_prefix("/etcetera/report.pdf", "/etc"));
        assert!(!path_under_prefix("/var/logger/app.log", "/var/log"));
        assert!(path_under_prefix("/var/log/syslog", "/var/log"));
    }
}
