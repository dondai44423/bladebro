//! Session-scoped Chrome profiles — the fix for cross-session
//! Chrome murder, orphaned processes, and profile-lock races.
//!
//! ## The problem
//!
//! Every bladebro process used to share `~/.blade/profile`.
//! Chrome's SingletonLock meant a second session's launch had
//! to KILL the first session's live Chrome — and if both were
//! alive, they murdered each other's browsers in a loop. On
//! SIGKILL/SIGTERM the Chrome + Xvfb processes were orphaned
//! forever (11 leaked Xvfb processes observed on one machine
//! after a day of testing).
//!
//! ## The model
//!
//! ```text
//! ~/.blade/
//!   profile/              ← seasoned TEMPLATE (never held by a running Chrome)
//!   profiles/
//!     sess-<pid>/         ← per-process live profile (Chrome's user-data-dir)
//!       .blade-owner      ← bladebro's pid (ownership for the reaper)
//! ```
//!
//! - **Launch**: reap orphans → copy template → session dir →
//!   Chrome launches with the session dir. Two sessions NEVER
//!   share a profile, so no lock conflict is possible.
//! - **Graceful exit / idle shutdown**: Chrome is SIGTERMed
//!   (flushes cookies/storage), the session dir is copied back
//!   over the template (sole survivor only), then removed.
//! - **SIGKILL**: nothing runs — the next launch's reaper finds
//!   the dead-owner session dir, kills its orphaned Chrome, and
//!   deletes it.
//!
//! Seasoning (S7: returning-visitor trust) is preserved via the
//! template copy in both directions.
//!
//! Module map: this file is the `SessionProfile` lifecycle — create/adopt,
//! teardown and the sole-survivor sync-back, template locks, and the path
//! helpers; children: `reap` (orphan reaper + Xvfb cleanup), `copy`
//! (profile-tree copy + its skip list).

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::{BladeError, Result};
use crate::platform;

mod copy;
mod reap;

use self::copy::copy_profile;
pub(crate) use self::copy::copy_profile_ex_report;
pub use self::reap::reap_orphans;
pub(crate) use self::reap::{profile_in_use, session_owner_dead, session_roots};

/// Import-generation marker at the top of a real-lane clone template. Every
/// import writes a fresh value; session copies carry it, and a sync-back only
/// replaces a template of the SAME generation (see `sync_back_impl`).
pub(crate) const IMPORT_MARKER: &str = ".blade-import";

/// Exclusive lease on one cross-session HTTP disk-cache slot under
/// `<blade_dir>/http-cache/slot-N`. Held for the browser's lifetime; the OS
/// releases the lock automatically on normal exit or SIGKILL so concurrent
/// sessions never share a Chromium Simple Cache directory.
pub(crate) struct HttpCacheSlot {
    dir: PathBuf,
    _lock: std::fs::File,
}

impl HttpCacheSlot {
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Number of concurrent persistent HTTP cache slots (beyond this, extra
/// concurrent sessions fall back cleanly to their per-session cache dir).
const HTTP_CACHE_SLOTS: usize = 4;

/// Try to claim an unused HTTP disk-cache slot under `root/http-cache/`.
/// Non-blocking: concurrent sessions step to the next free slot instantly.
pub(crate) fn acquire_http_cache_at(root: &Path) -> Option<HttpCacheSlot> {
    let base = root.join("http-cache");
    platform::secure_create_dir_all(&base).ok()?;
    for slot in 0..HTTP_CACHE_SLOTS {
        let lock_path = base.join(format!("slot-{slot}.lock"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        let Ok(file) = options.open(&lock_path) else {
            continue;
        };
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                continue;
            }
        }
        let dir = base.join(format!("slot-{slot}"));
        if create_private_profile_dir(&dir).is_err() {
            continue;
        }
        return Some(HttpCacheSlot { dir, _lock: file });
    }
    None
}

/// A per-process session profile. Cleaned up by [`cleanup`]
/// after Chrome has exited (never while Chrome holds it).
#[derive(Clone)]
pub struct SessionProfile {
    dir: PathBuf,
    /// Borrowed/custom profiles stay caller-owned regardless of their path.
    owned: bool,
    /// Whether to copy this profile back over the agent-lane template
    /// on cleanup (false for BLADE_FRESH ephemeral sessions).
    seasoned: bool,
    /// Real-lane sessions only: the realbrowser root
    /// (`<data-dir>/realbrowser/<id>`) whose `template/` this session
    /// syncs back to. `None` on the agent lane.
    real_root: Option<PathBuf>,
    /// Persistent RFC-9111 HTTP disk-cache slot for owned seasoned agent
    /// sessions (immutable JS/CSS/font bundles survive across sessions while
    /// HTML/API documents still honor Cache-Control/ETag).
    http_cache: Option<std::sync::Arc<HttpCacheSlot>>,
}

/// The OS lock protects stale-marker replacement and stays held through a copy.
/// Dropping it removes our PID marker before releasing the underlying handle.
pub(crate) struct TemplateLock {
    _file: std::fs::File,
    marker: PathBuf,
}
impl Drop for TemplateLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.marker);
    }
}

/// Owned profiles must be private before Chrome or the template copy writes.
/// Never chmod a borrowed path, symlink or directory another user can change.
fn create_private_profile_dir(dir: &Path) -> Result<()> {
    platform::secure_create_dir_all(dir)
        .map_err(|e| BladeError::Other(format!("cannot create profile dir: {e}")))?;
    let metadata = std::fs::symlink_metadata(dir)?;
    if !metadata.is_dir() {
        return Err(BladeError::Other(format!(
            "unsafe owned profile directory: {}",
            dir.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
            return Err(BladeError::Other(format!(
                "unsafe profile ownership or public write permissions: {}",
                dir.display()
            )));
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Prepare the operator's BLADE_PROFILE_DIR override: validate the target
/// and its ancestors, refuse symlinks / foreign ownership / non-dirs, and
/// lock the directory to 0700 (it holds the live cookie jar).
fn prepare_custom_profile_dir(d: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        crate::platform::validate_dir_ancestors(d)
            .map_err(|e| BladeError::Other(format!("BLADE_PROFILE_DIR {}: {e}", d.display())))?;
        let lock_private = |p: &Path| -> Result<()> {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| BladeError::Other(format!("cannot secure profile dir: {e}")))
        };
        match std::fs::symlink_metadata(d) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(BladeError::Other(format!(
                        "BLADE_PROFILE_DIR {} is a symlink — refusing it (possible local profile hijack)",
                        d.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(BladeError::Other(format!(
                        "BLADE_PROFILE_DIR {} is not a directory",
                        d.display()
                    )));
                }
                if meta.uid() != unsafe { libc::geteuid() } {
                    return Err(BladeError::Other(format!(
                        "BLADE_PROFILE_DIR {} is owned by another user — refusing it (possible local profile hijack)",
                        d.display()
                    )));
                }
                let mode = meta.permissions().mode() & 0o777;
                if mode & 0o077 != 0 {
                    eprintln!(
                        "[bladebro] WARNING: BLADE_PROFILE_DIR {} is group/other-accessible ({mode:o}) — it holds cookies and localStorage",
                        d.display()
                    );
                }
                lock_private(d)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(parent) = d.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        BladeError::Other(format!("cannot create profile dir parent: {e}"))
                    })?;
                }
                // mkdir(2): fails for ANY pre-placed object (file, dir or
                // symlink) — the profile can never be created through a
                // plant.
                std::fs::create_dir(d)
                    .map_err(|e| BladeError::Other(format!("cannot create profile dir: {e}")))?;
                // Re-validate what now exists (dir, ours, no symlink).
                let meta = std::fs::symlink_metadata(d)?;
                if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
                    return Err(BladeError::Other(format!(
                        "BLADE_PROFILE_DIR {} is not a plain directory owned by this user — refusing it",
                        d.display()
                    )));
                }
                lock_private(d)?;
            }
            Err(e) => return Err(BladeError::Other(format!("cannot stat profile dir: {e}"))),
        }
    }
    #[cfg(not(unix))]
    {
        crate::platform::secure_create_dir_all(d)
            .map_err(|e| BladeError::Other(format!("cannot create profile dir: {e}")))?;
    }
    Ok(())
}

/// Create the ephemeral (BLADE_FRESH) profile dir: unpredictable name +
/// exclusive mkdir + 0700 + ancestor validation. The name must be
/// unguessable (a pid-sprayed plant in shared /tmp must never land) and
/// creation must fail-if-exists (mkdir(2)) so a pre-placed object can
/// never be adopted.
fn create_ephemeral_profile_dir() -> Result<PathBuf> {
    let base = std::env::temp_dir();
    #[cfg(unix)]
    crate::platform::validate_dir_ancestors(&base).map_err(|e| {
        BladeError::Other(format!(
            "refusing an ephemeral profile under an unsafe temp path: {e}"
        ))
    })?;
    for _ in 0..5 {
        let candidate = base.join(format!("bladebro-chrome-{:x}", fresh_profile_entropy()));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(
                        &candidate,
                        std::fs::Permissions::from_mode(0o700),
                    );
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(BladeError::Other(format!("cannot create profile dir: {e}"))),
        }
    }
    Err(BladeError::Other(
        "cannot create profile dir: name collisions".into(),
    ))
}

/// Entropy for the ephemeral profile dir name: nanosecond clock XOR
/// ASLR-derived address entropy XOR a monotonic counter — unpredictable to
/// a local co-user without a new dependency (mirrors the updater's
/// rand_suffix idiom).
fn fresh_profile_entropy() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed) as u128;
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let aslr = &n as *const _ as usize as u128;
    t ^ aslr.rotate_left(64) ^ n.rotate_left(32)
}

impl SessionProfile {
    /// Create the session profile for this process: reap
    /// orphans from dead bladebro processes, then copy the
    /// seasoned template into a fresh per-process dir.
    pub fn create() -> Result<Self> {
        reap_orphans();

        let seasoned = !std::env::var("BLADE_FRESH")
            .map(|v| v == "1")
            .unwrap_or(false);

        let dir = if let Ok(custom) = std::env::var("BLADE_PROFILE_DIR") {
            // Explicit override of the LOCATION — not of the security
            // posture. The profile holds the live cookie jar, so the same
            // 0700 discipline as every other lane applies, and a
            // pre-planted directory/symlink in co-user-writable space is
            // refused instead of silently adopted (std::fs::create_dir_all
            // returns Ok through an attacker-created directory AND through
            // a symlink-to-dir, with no owner/type/mode validation).
            if !custom.is_empty() {
                let d = PathBuf::from(custom);
                prepare_custom_profile_dir(&d)?;
                return Ok(Self {
                    dir: d,
                    owned: false,
                    seasoned: false,
                    real_root: None,
                    http_cache: None,
                });
            }
            session_dir()
        } else if seasoned {
            session_dir()
        } else {
            // BLADE_FRESH=1: ephemeral temp dir. SECURITY: unpredictable
            // name + mkdir(2) exclusive create — a pid-predictable name in
            // shared /tmp let a local co-user pre-plant the dir with a
            // `Default/Cookies` symlink for Chromium to write the live
            // cookie DB through. Creation at ANY pre-placed object now
            // fails and the name cannot be guessed; 0700 because the dir
            // holds a full Chrome profile.
            create_ephemeral_profile_dir()?
        };

        let root = platform::blade_dir();
        Self::prepare_owned_dir(&root, &dir, seasoned)?;
        let http_cache = if seasoned && matches!(crate::browser::incognito_policy(), Ok(false)) {
            acquire_http_cache_at(&root).map(std::sync::Arc::new)
        } else {
            None
        };

        Ok(Self {
            dir,
            owned: true,
            seasoned,
            real_root: None,
            http_cache,
        })
    }

    /// Make `dir` this process's private profile under the agent-lane data
    /// root `root`: seeded from `root/profile` when seasoned, then marked
    /// with our pid. `root` is passed in, not re-resolved (see
    /// [`Self::sync_back_only_at`]).
    fn prepare_owned_dir(root: &Path, dir: &Path, seasoned: bool) -> Result<()> {
        // Only our own `sess-<pid>` can be an earlier same-pid process's
        // leftover; an ephemeral dir was created exclusively a moment ago.
        if dir == own_session_dir(root) {
            rescue_same_pid_leftover(root, dir, None)?;
        }
        // SECURITY: 0700 — the profile contains cookies and localStorage.
        // Plain create_dir_all gave umask perms (755 on default setups).
        create_private_profile_dir(dir)?;
        note_created_here(dir);
        std::fs::write(dir.join(".blade-owner"), std::process::id().to_string())
            .map_err(|e| BladeError::Other(format!("cannot mark profile ownership: {e}")))?;

        if seasoned {
            // Copy the seasoned template in (returning-visitor
            // trust). Best-effort: locked/missing files skip.
            let template = root.join("profile");
            if template.is_dir() {
                copy_profile(&template, dir);
            }
        }
        Ok(())
    }

    /// Create a real-lane session profile (clone mechanism): copy the
    /// imported template at `root/template` into a per-process session dir
    /// under `root/profiles/` — the same discipline the agent lane uses for
    /// its own template, so concurrent bladebro processes (daemon + MCP)
    /// never contend Chrome's SingletonLock on the clone, and the clone
    /// still ages through the sole-survivor sync-back.
    pub fn create_real(root: &Path) -> Result<Self> {
        reap_orphans();
        let dir = own_session_dir(root);
        rescue_same_pid_leftover(root, &dir, Some(root))?;
        if dir.exists() {
            // An earlier session of this same process: never copy on top.
            create_private_profile_dir(&dir)?;
            std::fs::remove_dir_all(&dir)
                .map_err(|e| BladeError::Other(format!("cannot replace stale profile: {e}")))?;
        }
        create_private_profile_dir(&dir)?;
        note_created_here(&dir);
        std::fs::write(dir.join(".blade-owner"), std::process::id().to_string())
            .map_err(|e| BladeError::Other(format!("cannot mark profile ownership: {e}")))?;
        let template = root.join("template");
        // Serialize against concurrent `import_template` (`rb refresh` / `rb on`)
        // and sole-survivor `sync_back_impl` so a launching session never copies
        // a half-swapped template directory.
        let mut lock = None;
        for attempt in 0..30 {
            if let Some(l) = Self::acquire_lock_at(root) {
                lock = Some(l);
                break;
            }
            if attempt < 29 {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        let _lock = lock.ok_or_else(|| {
            BladeError::Other(
                "browser clone template is busy (an import or sync is in progress) — retry shortly"
                    .into(),
            )
        })?;
        if template.is_dir() {
            copy_profile(&template, &dir);
        }
        Ok(Self {
            dir,
            owned: true,
            seasoned: false,
            real_root: Some(root.to_path_buf()),
            http_cache: None,
        })
    }

    /// Adopt an existing directory as the profile (real-browser profile
    /// mode): used as-is, never synced, never removed — `cleanup` only
    /// removes temp dirs for non-seasoned profiles, so the user's real
    /// profile is untouched on teardown.
    pub fn adopt(dir: &Path) -> Result<Self> {
        if !dir.is_dir() {
            return Err(BladeError::Other(format!(
                "profile dir not found: {}",
                dir.display()
            )));
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            owned: false,
            seasoned: false,
            real_root: None,
            http_cache: None,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Exclusive persistent HTTP disk-cache directory for owned seasoned
    /// agent-lane sessions (None for ephemeral/incognito/real/custom runs).
    pub fn http_cache_dir(&self) -> Option<&Path> {
        self.http_cache.as_deref().map(HttpCacheSlot::dir)
    }

    /// Any blade-owned per-process session dir (agent lane OR real-lane clone).
    /// Never true for borrowed `BLADE_PROFILE_DIR` or adopted live user profiles
    /// (`rb mode profile`).
    pub(crate) fn is_owned(&self) -> bool {
        self.owned
    }

    /// Discard an owned session dir from a failed launch attempt WITHOUT syncing
    /// it back over the template (an unstarted/crashed launch must never replace
    /// a good template). No-op for borrowed/adopted user profiles.
    pub fn discard_unstarted(&self) {
        if self.owned {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// An owned agent-lane session at `dir`, without the template copy or
    /// reaper run that `create` performs against the process-global data dir.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn owned_for_test(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            owned: true,
            seasoned: false,
            real_root: None,
            http_cache: None,
        }
    }

    /// Called AFTER Chrome has fully exited. Copies the session
    /// profile back over the template (sole survivor only, so
    /// concurrent sessions don't clobber each other), then
    /// removes the session dir.
    pub fn cleanup(&self) {
        if !self.owned {
            return;
        }
        if let Some(root) = &self.real_root {
            // Real-lane (clone) session: sync back into this browser's own
            // template under the realbrowser root.
            Self::sync_back_impl(
                root,
                "template",
                "template.sync",
                ".template.old",
                &self.dir,
            );
            return;
        }
        if !self.seasoned {
            let _ = std::fs::remove_dir_all(&self.dir);
            return;
        }
        Self::sync_back_and_remove(&self.dir);
    }

    /// Serialize cleanup/import/sync and stale PID-marker replacement across
    /// processes. OS locks release on crashes; live pre-4.1 markers still win.
    pub(crate) fn acquire_lock_at(root: &Path) -> Option<TemplateLock> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        let file = options.open(root.join(".template.guard")).ok()?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                return None;
            }
        }
        let marker = root.join(".template.lock");
        if marker.exists() {
            if !template_lock_stale(&marker) && !marker_superseded_by_guard(&marker) {
                return None;
            }
            std::fs::remove_file(&marker).ok()?;
        }
        let mut output = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&marker)
            .ok()?;
        let lock = TemplateLock {
            _file: file,
            marker,
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        writeln!(output, "{} {}", std::process::id(), now).ok()?;
        Some(lock)
    }

    /// Promote a fully-written temp profile into the template atomically:
    /// move the old template aside to `old`, then rename the new one in; if
    /// the promote fails, put the old one back. This never leaves the
    /// template missing.
    fn swap_into_template(tmp: &Path, template: &Path, old: &Path) {
        let _ = std::fs::remove_dir_all(old);
        let _ = std::fs::rename(template, old);
        if std::fs::rename(tmp, template).is_ok() {
            let _ = std::fs::remove_dir_all(old);
        } else {
            let _ = std::fs::rename(old, template);
        }
    }

    /// Copy a session profile into the template at `root` without removing
    /// the session dir. Used by the orphan reaper to rescue a dead session's
    /// state on the next launch (graceful-kill the orphan, flush, then copy).
    /// The template is only replaced after Chrome is dead, so the copy is
    /// never taken from a live, un-flushed profile.
    ///
    /// `root` is passed in rather than re-resolved: `blade_dir()` reads the
    /// process-global env, and a second resolution could land in a different
    /// directory than the reap that called us (the test suite flips
    /// BLADE_HOME on other threads).
    fn sync_back_only_at(root: &Path, dir: &Path) {
        if other_live_sessions_at(&root.join("profiles")) {
            return;
        }
        let Some(_lock) = Self::acquire_lock_at(root) else {
            return;
        };
        let tmp = root.join(".profile.sync");
        let _ = std::fs::remove_dir_all(&tmp);
        copy_profile(dir, &tmp);
        if tmp.is_dir() {
            Self::swap_into_template(&tmp, &root.join("profile"), &root.join(".profile.old"));
        }
    }

    /// Claim first-run warming via an O_EXCL marker file. Returns true if
    /// this process should warm the profile (first run ever, or previous
    /// warming failed and the marker was released). Also re-warms if the
    /// template profile is empty/missing (e.g. manually deleted).
    /// BLADE_NO_WARMING=1 disables warming entirely (privacy: no default
    /// visits to google.com/github.com/wikipedia.org).
    pub fn claim_warming() -> bool {
        if std::env::var("BLADE_NO_WARMING")
            .map(|v| v == "1")
            .unwrap_or(false)
        {
            return false;
        }
        let marker = platform::blade_dir().join(".warmed");
        // If the template profile is empty or missing, warming is needed
        // regardless of the marker (the profile was deleted/reset).
        let template = platform::blade_dir().join("profile");
        let template_empty = !template.is_dir()
            || template
                .read_dir()
                .map(|mut d| d.next().is_none())
                .unwrap_or(true);
        if template_empty {
            let _ = std::fs::remove_file(&marker);
        }
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&marker)
            .is_ok()
    }

    /// Release the warming marker on failure so the next launch retries.
    pub fn release_warming() {
        let marker = platform::blade_dir().join(".warmed");
        let _ = std::fs::remove_file(&marker);
    }

    /// Static cleanup for after the Browser (and its profile)
    /// has been consumed by Drop. Detects seasoning from the
    /// path: only `~/.blade/profiles/sess-*` dirs sync back.
    pub fn cleanup_dir(dir: &Path) {
        if let Some(root) = real_root_of_session(dir) {
            // Real-lane (clone) session: sync back to the browser's own
            // template under the realbrowser root.
            Self::sync_back_impl(&root, "template", "template.sync", ".template.old", dir);
            return;
        }
        let profiles = platform::blade_dir().join("profiles");
        let is_session = dir.starts_with(&profiles)
            && dir
                .file_name()
                .map(|n| n.to_string_lossy().starts_with("sess-"))
                .unwrap_or(false);
        if is_session {
            Self::sync_back_and_remove(dir);
        } else {
            // Ephemeral (BLADE_FRESH) dir: only a dir WE created — an
            // unpredictable `bladebro-chrome-<entropy>` name directly under
            // temp_dir whose owner marker names this pid — is removed. The
            // name is entropy-based since 2026-10-07 (a pid-predictable
            // name was the pre-plant target), so the marker, not the name,
            // is the ownership proof; the prefix check keeps the removal
            // inside the scheme.
            let under_temp = dir
                .parent()
                .is_some_and(|p| p == std::env::temp_dir().as_path());
            let named = dir
                .file_name()
                .map(|n| n.to_string_lossy().starts_with("bladebro-chrome-"))
                .unwrap_or(false);
            let mine = std::fs::read_to_string(dir.join(".blade-owner"))
                .ok()
                .is_some_and(|s| s.trim() == std::process::id().to_string());
            if under_temp && named && mine {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    fn sync_back_and_remove(dir: &Path) {
        Self::sync_back_impl(
            &platform::blade_dir(),
            "profile",
            ".profile.sync",
            ".profile.old",
            dir,
        );
    }

    /// Real-lane static teardown: sync a clone session back to its
    /// realbrowser root's template and remove it.
    pub fn sync_back_real(root: &Path, dir: &Path) {
        Self::sync_back_impl(root, "template", "template.sync", ".template.old", dir);
    }

    /// Sole-survivor copy-back: if another live session exists, skip — its
    /// state wins when IT exits. Shared by the agent lane (`profile`) and
    /// the real lane (`template` under the realbrowser root).
    fn sync_back_impl(
        root: &Path,
        template_name: &str,
        tmp_name: &str,
        old_name: &str,
        dir: &Path,
    ) {
        if !other_live_sessions_at(&root.join("profiles")) {
            let mut lock = None;
            for attempt in 0..5 {
                if let Some(l) = Self::acquire_lock_at(root) {
                    lock = Some(l);
                    break;
                }
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            if let Some(_lock) = lock {
                let template = root.join(template_name);
                // Checked under the lock the importer holds: a session cloned
                // from an earlier import (`rb refresh`, a re-import for another
                // profile root) would otherwise swap its stale copy back over
                // the fresh template on exit — or via the reaper if it died.
                // Templates without the marker (agent lane) match sessions
                // without one, so their sync-back is unchanged.
                if import_generation(dir) != import_generation(&template) {
                    eprintln!(
                        "[bladebro] the clone was re-imported while session {} ran — its copy \
                         is discarded instead of overwriting the new import",
                        dir.display()
                    );
                } else {
                    let tmp = root.join(tmp_name);
                    let _ = std::fs::remove_dir_all(&tmp);
                    copy_profile(dir, &tmp);
                    if tmp.is_dir() {
                        Self::swap_into_template(&tmp, &template, &root.join(old_name));
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// How long one template copy may plausibly hold the lock marker.
const TEMPLATE_LOCK_GRACE_SECS: u64 = 120;

/// Called with the OS guard held, which no 4.1+ holder can share: a marker
/// naming a live pid can then only be a pre-4.1 copier (marker only, no OS
/// lock) mid-copy. A marker naming THIS pid is not that — this process holds
/// no other guard, so it is an earlier incarnation's corpse (pid reuse: a
/// container entrypoint gets the same pid every boot). Nor is one older than
/// a copy takes: the live pid behind it was reused. Either way, left alone
/// it fails every sync-back (logins stop persisting) and every `rb import`.
fn marker_superseded_by_guard(marker: &Path) -> bool {
    let text = std::fs::read_to_string(marker).unwrap_or_default();
    let mut it = text.split_whitespace();
    if it.next().and_then(|p| p.parse::<u32>().ok()) == Some(std::process::id()) {
        return true;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    it.next()
        .and_then(|ts| ts.parse::<u64>().ok())
        .is_some_and(|ts| now.saturating_sub(ts) > TEMPLATE_LOCK_GRACE_SECS)
}

/// The import generation a profile tree carries (`IMPORT_MARKER`), if any.
fn import_generation(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(IMPORT_MARKER))
        .ok()
        .map(|s| s.trim().to_string())
}

/// Owner pids of live bladebro sessions under `profiles` (this process
/// excluded) — what `rb refresh` / `rb forget` must not run under. A dir
/// still being created has no `.blade-owner` yet; its `sess-<pid>` name
/// stands in, as in the reaper.
pub(crate) fn live_session_owners(profiles: &Path) -> Vec<u32> {
    let my_pid = std::process::id();
    let Ok(entries) = std::fs::read_dir(profiles) else {
        return Vec::new();
    };
    let mut pids: Vec<u32> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let named = name.strip_prefix("sess-")?.parse::<u32>().ok();
            std::fs::read_to_string(entry.path().join(".blade-owner"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .or(named)
        })
        .filter(|&pid| pid != my_pid && platform::process_alive(pid))
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Is the template-copy lock stale (owner dead or older than a grace
/// period)? A crashed holder must never block sync-backs forever.
fn template_lock_stale(lock: &Path) -> bool {
    let text = std::fs::read_to_string(lock).unwrap_or_default();
    let mut it = text.split_whitespace();
    match (it.next(), it.next()) {
        (Some(pid_s), Some(ts_s)) => {
            if let Ok(pid) = pid_s.parse::<u32>() {
                return !platform::process_alive(pid);
            }
            // Unparseable pid: fall through to age check.
            if let Ok(ts) = ts_s.parse::<u64>() {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                return now.saturating_sub(ts) > TEMPLATE_LOCK_GRACE_SECS;
            }
            true
        }
        _ => {
            // Legacy/empty lock: treat as stale after a grace period so a
            // half-written pre-update lock cannot wedge sync forever.
            std::fs::metadata(lock)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .map(|age| age.as_secs() > TEMPLATE_LOCK_GRACE_SECS)
                .unwrap_or(true)
        }
    }
}

/// This process's session profile dir.
fn session_dir() -> PathBuf {
    own_session_dir(&platform::blade_dir())
}

/// This process's session dir under a data root (`root/profiles/sess-<pid>`).
fn own_session_dir(root: &Path) -> PathBuf {
    root.join("profiles")
        .join(format!("sess-{}", std::process::id()))
}

/// Session dirs this process created. `sess-<pid>` is unique only among
/// LIVE processes: our name on a dir that is not in here was left by an
/// earlier process with the same pid.
static CREATED_HERE: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn note_created_here(dir: &Path) {
    let mut created = CREATED_HERE.lock().unwrap_or_else(|e| e.into_inner());
    if !created.iter().any(|d| d == dir) {
        created.push(dir.to_path_buf());
    }
}

/// An earlier process with our pid crashed (a container restart reuses the
/// entrypoint's pid; plain pid reuse does the rest) and left `dir`. The
/// reaper skips our own pid, so this is the one chance to stop its browser
/// and sync its state back before the new session replaces it — reusing it
/// would copy the template over the crashed session's cookies.
fn rescue_same_pid_leftover(root: &Path, dir: &Path, real_root: Option<&Path>) -> Result<()> {
    let leftover = std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir())
        && !CREATED_HERE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|d| d == dir);
    if !leftover || reap::reap_dead_session(root, dir, real_root) {
        return Ok(());
    }
    Err(BladeError::Other(format!(
        "session profile {d} is still in use by a process (browser or launcher) that an earlier bladebro process with this pid left running; stop the process started with --user-data-dir={d}, then retry",
        d = dir.display()
    )))
}

/// Root of a real-lane session dir (`<root>/profiles/sess-<pid>` →
/// `<root>`), or None when `dir` is not a real-lane session.
pub fn real_root_of_session(dir: &Path) -> Option<PathBuf> {
    let profiles = dir.parent()?;
    if profiles
        .file_name()
        .map(|n| n != "profiles")
        .unwrap_or(true)
    {
        return None;
    }
    let root = profiles.parent()?;
    let in_realbrowser = root
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n == "realbrowser")
        .unwrap_or(false);
    let is_session = dir
        .file_name()
        .map(|n| n.to_string_lossy().starts_with("sess-"))
        .unwrap_or(false);
    if in_realbrowser && is_session && root.starts_with(platform::blade_dir()) {
        Some(root.to_path_buf())
    } else {
        None
    }
}

/// Are there OTHER session dirs under `profiles` whose owner bladebro is
/// alive?
fn other_live_sessions_at(profiles: &Path) -> bool {
    !live_session_owners(profiles).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn reused_owned_profile_is_private_without_chmodding_ancestors() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("blade-profile-mode-{}", std::process::id()));
        let dir = root.join("profile");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("existing"), b"preserve").unwrap();
        create_private_profile_dir(&dir).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(std::fs::read(dir.join("existing")).unwrap(), b"preserve");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn ephemeral_profile_creation_is_private_and_unique() {
        use std::os::unix::fs::PermissionsExt;
        let a = create_ephemeral_profile_dir().unwrap();
        let b = create_ephemeral_profile_dir().unwrap();
        assert_ne!(a, b, "names must be unpredictable, not pid-based");
        let name = a.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("bladebro-chrome-"));
        let meta = std::fs::metadata(&a).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn ephemeral_cleanup_removes_only_our_marked_dir() {
        // Our marked dir is removed...
        let a = create_ephemeral_profile_dir().unwrap();
        std::fs::write(a.join(".blade-owner"), std::process::id().to_string()).unwrap();
        SessionProfile::cleanup_dir(&a);
        assert!(
            !a.exists(),
            "an owned, marked ephemeral dir must be removed"
        );
        // ...a same-scheme dir with a FOREIGN owner marker survives...
        let b = create_ephemeral_profile_dir().unwrap();
        std::fs::write(b.join(".blade-owner"), "1").unwrap();
        SessionProfile::cleanup_dir(&b);
        assert!(b.exists(), "a foreign marker must never authorize removal");
        // ...and an unmarked plant at a scheme name survives too.
        let planted = std::env::temp_dir().join("bladebro-chrome-planted-test");
        let _ = std::fs::remove_dir_all(&planted);
        std::fs::create_dir_all(&planted).unwrap();
        SessionProfile::cleanup_dir(&planted);
        assert!(planted.exists(), "an unmarked dir must never be removed");
        let _ = std::fs::remove_dir_all(&b);
        let _ = std::fs::remove_dir_all(&planted);
    }

    #[cfg(unix)]
    #[test]
    fn owned_profile_refuses_symlinks_and_public_write_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root =
            std::env::temp_dir().join(format!("blade-profile-refusal-{}", std::process::id()));
        let target = root.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(target.join("existing"), b"preserve").unwrap();
        let link = root.join("link");
        symlink(&target, &link).unwrap();
        assert!(create_private_profile_dir(&link).is_err());
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(std::fs::read(target.join("existing")).unwrap(), b"preserve");
        let writable = root.join("public");
        std::fs::create_dir(&writable).unwrap();
        std::fs::set_permissions(&writable, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(create_private_profile_dir(&writable).is_err());
        assert_eq!(
            std::fs::metadata(&writable).unwrap().permissions().mode() & 0o777,
            0o777
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    use super::copy::copy_profile;
    use super::reap::{reap_orphans_at, restore_interrupted_swap};

    #[test]
    fn copy_skips_singleton_files() {
        let src = std::env::temp_dir().join("bladebro-test-copy-src");
        let dst = std::env::temp_dir().join("bladebro-test-copy-dst");
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dst);
        std::fs::create_dir_all(src.join("Default")).unwrap();
        std::fs::write(src.join("Default/Cookies"), b"cookie-data").unwrap();
        std::fs::write(src.join("SingletonLock"), b"host-1234").unwrap();
        std::fs::write(src.join("Preferences"), b"{}").unwrap();

        copy_profile(&src, &dst);

        assert!(dst.join("Default/Cookies").exists());
        assert!(dst.join("Preferences").exists());
        assert!(!dst.join("SingletonLock").exists());

        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dst);
    }

    #[test]
    fn copy_keeps_files_nested_deeper_than_six_levels() {
        // A real profile's extension packages nest well past six levels
        // (uBlock Origin ships lib/codemirror/addon/<group>/*.js); a clone
        // that silently drops those files breaks the user's extensions.
        let root = std::env::temp_dir().join(format!("bladebro-test-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (src, dst) = (root.join("src"), root.join("dst"));
        let rel = "Default/Extensions/cjpalhdlnbpafiamejdnhcphjbkeiagm/1.62.0_0/lib/codemirror/addon/fold/foldcode.js";
        std::fs::create_dir_all(src.join(rel).parent().unwrap()).unwrap();
        std::fs::write(src.join(rel), b"// addon").unwrap();

        copy_profile(&src, &dst);

        let copied = dst.join(rel).is_file();
        let _ = std::fs::remove_dir_all(&root);
        assert!(copied, "{rel} must survive the profile copy");
    }

    #[test]
    fn copy_reports_what_the_depth_bound_cuts() {
        let root =
            std::env::temp_dir().join(format!("bladebro-test-too-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (src, dst) = (root.join("src"), root.join("dst"));
        let mut leaf = src.clone();
        for i in 0..=super::copy::MAX_COPY_DEPTH {
            leaf.push(format!("d{i}"));
        }
        std::fs::create_dir_all(&leaf).unwrap();
        std::fs::write(leaf.join("deepest"), b"x").unwrap();
        std::fs::write(src.join("shallow"), b"x").unwrap();

        let cut = copy_profile(&src, &dst);

        let shallow = dst.join("shallow").is_file();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            cut, 1,
            "the cut directory must be counted, not dropped silently"
        );
        assert!(shallow);
    }

    #[test]
    fn copy_tolerates_missing_src() {
        let src = std::env::temp_dir().join("bladebro-test-nonexistent");
        let dst = std::env::temp_dir().join("bladebro-test-copy-dst2");
        let _ = std::fs::remove_dir_all(&dst);
        copy_profile(&src, &dst); // must not panic
    }

    /// Verify the reaper syncs a dead session's state back to the
    /// template BEFORE deleting it. This is the fix for issue #5:
    /// cookies were lost when sessions were killed without graceful
    /// shutdown, because the reaper just deleted the session dir.

    #[test]
    fn stale_lock_with_dead_owner_is_broken_and_acquired() {
        // Hermetic: locks live in a temp dir, never the shared real one.
        let dir = std::env::temp_dir().join(format!("bladebro-lock-dead-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let lock = dir.join(".template.lock.test-dead");
        let _ = std::fs::remove_file(&lock);
        // A dead pid must never wedge sync: the lock must read as stale.
        std::fs::write(&lock, "999999999 0\n").unwrap();
        assert!(
            template_lock_stale(&lock),
            "lock owned by a dead pid must be stale"
        );
        let _ = std::fs::remove_file(&lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_lock_with_live_owner_is_not_stale() {
        // Hermetic: locks live in a temp dir, never the shared real one.
        let dir = std::env::temp_dir().join(format!("bladebro-lock-live-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let lock = dir.join(".template.lock.test-live");
        let _ = std::fs::remove_file(&lock);
        let me = std::process::id();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        std::fs::write(&lock, format!("{me} {now}\n")).unwrap();
        assert!(
            !template_lock_stale(&lock),
            "live owner lock must not be stale"
        );
        let _ = std::fs::remove_file(&lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn unix_now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    /// Take a guard this test has just released. A test on another thread
    /// may be spawning a child at that moment: between fork and exec the
    /// child holds a copy of every open descriptor (close-on-exec only fires
    /// at exec), our dropped `.template.guard` included, so its flock
    /// outlives our drop briefly. Retry for up to 1 s instead of failing on
    /// that; a lock that is really still held keeps returning None.
    fn acquire_after_release(root: &Path) -> Option<TemplateLock> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            let lock = SessionProfile::acquire_lock_at(root);
            if lock.is_some() || std::time::Instant::now() >= deadline {
                return lock;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn template_guard_supersedes_a_leftover_marker_naming_this_pid() {
        // A holder crashed mid-copy and left its marker; the restart reused
        // its pid (a container entrypoint gets the same pid every boot).
        // Holding the OS guard proves no 4.1+ process holds the lock, and
        // this process holds no other guard: the marker is a corpse.
        let root =
            std::env::temp_dir().join(format!("blade-template-ownpid-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(".template.lock"),
            format!("{} {}\n", std::process::id(), unix_now()),
        )
        .unwrap();
        let lock = SessionProfile::acquire_lock_at(&root);
        let acquired = lock.is_some();
        drop(lock);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(
            acquired,
            "a marker naming this pid must not wedge sync-back forever"
        );
    }

    #[cfg(unix)]
    #[test]
    fn template_guard_bounds_a_live_foreign_marker_to_the_copy_grace() {
        // pid reuse: the marker names a pid that a later, unrelated process
        // now holds. A pre-4.1 copier (marker only, no OS lock) mid-copy
        // still wins; one that old was never a copy in progress.
        let root =
            std::env::temp_dir().join(format!("blade-template-reused-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // Our parent (the test runner) is a live process that is not us.
        // Spawning a stand-in would hand a copy of other tests' held guards
        // to the child until its exec (see `acquire_after_release`).
        let unrelated = std::os::unix::process::parent_id();
        let marker = root.join(".template.lock");
        std::fs::write(&marker, format!("{unrelated} {}\n", unix_now())).unwrap();
        let fresh = SessionProfile::acquire_lock_at(&root).is_some();
        std::fs::write(&marker, format!("{unrelated} {}\n", unix_now() - 3600)).unwrap();
        let old = acquire_after_release(&root);
        let old_acquired = old.is_some();
        drop(old);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(!fresh, "a fresh live marker is a pre-4.1 copy in progress");
        assert!(
            old_acquired,
            "a live pid behind an hour-old marker is pid reuse, not a copier"
        );
    }

    #[test]
    fn crashed_session_with_this_pid_is_rescued_not_overwritten() {
        // A fixed pid + persistent data dir: an earlier incarnation of THIS
        // pid crashed and left `sess-<pid>`. The reaper skips our own pid,
        // so preparing the new session is the only chance to rescue it.
        let root = std::env::temp_dir().join(format!("blade-same-pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("profile/Default")).unwrap();
        std::fs::write(root.join("profile/Default/Cookies"), "template").unwrap();
        let dir = root
            .join("profiles")
            .join(format!("sess-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Default")).unwrap();
        std::fs::write(dir.join(".blade-owner"), std::process::id().to_string()).unwrap();
        std::fs::write(dir.join("Default/Cookies"), "crashed-session").unwrap();

        SessionProfile::prepare_owned_dir(&root, &dir, true).unwrap();
        let rescued = std::fs::read_to_string(root.join("profile/Default/Cookies")).unwrap();
        let seeded = std::fs::read_to_string(dir.join("Default/Cookies")).unwrap();

        // A second launch in the SAME process lifetime reuses its own dir:
        // nothing of ours is synced or replaced mid-life.
        std::fs::write(dir.join("Default/Cookies"), "this-lifetime").unwrap();
        SessionProfile::prepare_owned_dir(&root, &dir, true).unwrap();
        let template_after_reuse =
            std::fs::read_to_string(root.join("profile/Default/Cookies")).unwrap();
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(
            rescued, "crashed-session",
            "the crashed session's state must reach the template"
        );
        assert_eq!(seeded, "crashed-session");
        assert_eq!(template_after_reuse, "crashed-session");
    }

    #[test]
    fn template_guard_excludes_concurrent_handles_and_recovers_after_drop() {
        let root =
            std::env::temp_dir().join(format!("blade-template-guard-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let held = SessionProfile::acquire_lock_at(&root).unwrap();
        std::fs::remove_file(root.join(".template.lock")).unwrap();
        assert!(
            SessionProfile::acquire_lock_at(&root).is_none(),
            "missing marker must not bypass OS ownership"
        );
        drop(held);
        let next = acquire_after_release(&root).expect("released lock must be reusable");
        assert!(root.join(".template.lock").exists());
        drop(next);
        assert!(!root.join(".template.lock").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reaper_preserves_active_template_staging() {
        let root = std::env::temp_dir().join(format!("blade-live-staging-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".profile.sync")).unwrap();
        std::fs::create_dir_all(root.join(".profile.old")).unwrap();
        std::fs::create_dir_all(root.join("profile")).unwrap();
        std::fs::write(root.join(".profile.sync/in-progress"), "copying").unwrap();
        std::fs::write(root.join(".profile.old/last-good"), "backup").unwrap();
        // Another live transaction holds the template lock (a separate
        // handle: the OS guard excludes it like another process).
        let held = SessionProfile::acquire_lock_at(&root).unwrap();
        reap_orphans_at(&root);
        drop(held);
        let survived = root.join(".profile.sync/in-progress").exists()
            && root.join(".profile.old/last-good").exists();
        std::fs::remove_dir_all(root).unwrap();
        assert!(
            survived,
            "startup reaper must not delete another live template transaction"
        );
    }

    #[test]
    fn reaper_syncs_back_before_delete() {
        // Hermetic: a temp root, never the shared real data dir. The env is
        // process-global and parallel tests flip BLADE_HOME; the pre-fix
        // version resolved the root twice (reap entry + sync) and could be
        // split across two directories by a flip — and it mutated the real
        // install (deleted its session dirs, swapped its template).
        let root =
            std::env::temp_dir().join(format!("bladebro-test-reaper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let profiles_dir = root.join("profiles");
        let template_dir = root.join("profile");

        // Template with a marker file the sync must REPLACE, not merge into.
        std::fs::create_dir_all(template_dir.join("Default")).unwrap();
        std::fs::write(template_dir.join("Default/Cookies"), b"template-cookie-db").unwrap();
        std::fs::write(template_dir.join("stale-marker"), b"old-template").unwrap();

        // Create a fake dead session with a marker file.
        let test_pid = 999_999_999u32; // guaranteed dead pid
        let sess_dir = profiles_dir.join(format!("sess-{test_pid}"));
        std::fs::create_dir_all(sess_dir.join("Default")).unwrap();
        std::fs::write(sess_dir.join(".blade-owner"), test_pid.to_string()).unwrap();
        std::fs::write(sess_dir.join("Default/Cookies"), b"fake-cookie-db-data").unwrap();

        // Run the reaper against the temp root.
        reap_orphans_at(&root);

        // Session dir should be gone.
        assert!(!sess_dir.exists(), "reaper should have removed session dir");

        // Template should have the marker file from the session,
        // proving sync_back ran before deletion.
        let template_cookie = template_dir.join("Default/Cookies");
        assert!(
            template_cookie.exists(),
            "template should have Cookies file after reaper synced"
        );
        let content = std::fs::read(&template_cookie).unwrap_or_default();
        assert_eq!(
            content, b"fake-cookie-db-data",
            "template cookie DB should contain session data"
        );
        assert!(
            !template_dir.join("stale-marker").exists(),
            "template must be replaced by the sync, not merged into"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// `rb refresh` (or a re-import for another profile root) replaces the
    /// clone template while an older session may still run on a copy of the
    /// previous import. That session's exit — or the reaper, if it died —
    /// must not swap its stale copy back over the fresh import.
    #[test]
    fn real_sync_back_never_overwrites_a_newer_import() {
        let home =
            std::env::temp_dir().join(format!("bladebro-test-reimport-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let root = home.join("realbrowser/helium");
        let template = root.join("template");
        std::fs::create_dir_all(template.join("Default")).unwrap();
        std::fs::write(template.join(IMPORT_MARKER), "import-2").unwrap();
        std::fs::write(template.join("Default/Cookies"), b"fresh-import").unwrap();

        // Graceful exit of a session cloned from the previous import.
        let stale = root.join("profiles/sess-999999998");
        std::fs::create_dir_all(stale.join("Default")).unwrap();
        std::fs::write(stale.join(IMPORT_MARKER), "import-1").unwrap();
        std::fs::write(stale.join("Default/Cookies"), b"stale-clone").unwrap();
        SessionProfile::sync_back_real(&root, &stale);
        let after_exit = std::fs::read(template.join("Default/Cookies")).unwrap();

        // A dead session from the previous import, found by the reaper.
        std::fs::create_dir_all(stale.join("Default")).unwrap();
        std::fs::write(stale.join(".blade-owner"), "999999998").unwrap();
        std::fs::write(stale.join(IMPORT_MARKER), "import-1").unwrap();
        std::fs::write(stale.join("Default/Cookies"), b"stale-clone").unwrap();
        reap_orphans_at(&home);
        let reaped = !stale.exists();
        let after_reap = std::fs::read(template.join("Default/Cookies")).unwrap();

        // A session cloned from THIS import still syncs back as before.
        let current = root.join("profiles/sess-999999997");
        std::fs::create_dir_all(current.join("Default")).unwrap();
        std::fs::write(current.join(IMPORT_MARKER), "import-2").unwrap();
        std::fs::write(current.join("Default/Cookies"), b"aged-clone").unwrap();
        SessionProfile::sync_back_real(&root, &current);
        let after_current = std::fs::read(template.join("Default/Cookies")).unwrap();

        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(
            after_exit, b"fresh-import",
            "stale session exit clobbered the import"
        );
        assert!(reaped, "the dead stale session must still be removed");
        assert_eq!(after_reap, b"fresh-import", "reaper clobbered the import");
        assert_eq!(
            after_current, b"aged-clone",
            "current session must still age the clone"
        );
    }

    /// The reaper must not delete the template when a sync-swap was SIGKILLed
    /// mid-way (profile moved to .profile.old but the new copy not yet in).
    /// .profile.old is then the ONLY surviving profile; delete = data loss.
    #[test]
    fn reaper_restores_template_displaced_by_interrupted_swap() {
        // Hermetic: run against a temp blade dir, not the shared ~/.blade that
        // other reaper tests mutate in parallel.
        let blade_dir = std::env::temp_dir().join("bladebro-test-swap");
        let _ = std::fs::remove_dir_all(&blade_dir);

        // Simulate the crash state: template was moved aside, new copy never
        // renamed in. `profile` is missing; `.profile.old` holds the profile.
        std::fs::create_dir_all(blade_dir.join(".profile.old").join("Default")).unwrap();
        std::fs::write(
            blade_dir.join(".profile.old").join("Default/Cookies"),
            b"displaced-cookie",
        )
        .unwrap();

        // The displaced profile must be resurrected, not deleted.
        assert!(
            restore_interrupted_swap(&blade_dir),
            "swap-restore should trigger"
        );
        assert_eq!(
            std::fs::read(blade_dir.join("profile/Default/Cookies")).unwrap(),
            b"displaced-cookie"
        );
        assert!(
            !blade_dir.join(".profile.old").exists(),
            ".profile.old consumed by restore"
        );

        // When the template is already present, .profile.old is just staging
        // and must be dropped without disturbing `profile`.
        std::fs::write(blade_dir.join("profile/Default/Cookies"), b"live").unwrap();
        std::fs::create_dir_all(blade_dir.join(".profile.old")).unwrap();
        assert!(
            !restore_interrupted_swap(&blade_dir),
            "no restore when profile present"
        );
        assert_eq!(
            std::fs::read(blade_dir.join("profile/Default/Cookies")).unwrap(),
            b"live",
            "present template must be left untouched"
        );
        assert!(
            !blade_dir.join(".profile.old").exists(),
            "stale .profile.old cleaned"
        );

        let _ = std::fs::remove_dir_all(&blade_dir);
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn adopted_temporary_profile_survives_both_cleanup_paths() {
        let dir =
            std::env::temp_dir().join(format!("blade-borrowed-profile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("user-data");
        std::fs::write(&marker, "must survive").unwrap();
        let profile = SessionProfile::adopt(&dir).unwrap();
        profile.cleanup();
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap(),
            "must survive",
            "a borrowed profile is never ours to delete"
        );
        SessionProfile::cleanup_dir(&dir);
        assert!(
            marker.is_file(),
            "path-only cleanup must preserve unowned directories"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn http_cache_slots_isolate_concurrent_sessions_and_release_on_drop() {
        let root = std::env::temp_dir().join(format!(
            "blade-http-cache-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let s0 = acquire_http_cache_at(&root).expect("slot-0");
        assert!(s0.dir().ends_with("slot-0"));
        assert!(s0.dir().is_dir());

        let s1 = acquire_http_cache_at(&root).expect("slot-1 while slot-0 held");
        assert!(s1.dir().ends_with("slot-1"));
        assert_ne!(s0.dir(), s1.dir());

        drop(s0);
        let reclaimed = acquire_http_cache_at(&root).expect("reclaim slot-0 after drop");
        assert!(
            reclaimed.dir().ends_with("slot-0"),
            "dropped slot must be reclaimed for the next session"
        );
        drop(s1);
        drop(reclaimed);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Issue #102: cloning a real profile (or copying a pre-existing template
    /// into a session dir) must never copy PWA registries/assets or the
    /// per-session Linux XDG sandbox, while still preserving cookies, storage,
    /// and preferences.
    #[test]
    fn copy_profile_excludes_pwa_registries_and_xdg_sandbox() {
        let root = std::env::temp_dir().join(format!(
            "blade-copy-pwa-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(src.join("Profile 1/Network")).unwrap();
        std::fs::create_dir_all(src.join("Profile 1/Sync Data/LevelDB")).unwrap();
        std::fs::create_dir_all(src.join("Profile 1/Web Applications/_crx_abc")).unwrap();
        std::fs::create_dir_all(src.join("Profile 1/WebApps")).unwrap();
        std::fs::create_dir_all(src.join(".blade-xdg-data/applications")).unwrap();
        std::fs::write(src.join("Profile 1/Network/Cookies"), b"cookie-db").unwrap();
        std::fs::write(src.join("Profile 1/Preferences"), b"{}").unwrap();
        std::fs::write(src.join("Profile 1/PreferredApps"), b"{}").unwrap();
        std::fs::write(src.join("Profile 1/Sync Data/LevelDB/000001.ldb"), b"pwa").unwrap();
        std::fs::write(
            src.join("Profile 1/Web Applications/_crx_abc/manifest.json"),
            b"{}",
        )
        .unwrap();
        std::fs::write(src.join("Profile 1/WebApps/000001.ldb"), b"pwa").unwrap();
        std::fs::write(
            src.join(".blade-xdg-data/applications/chrome-abc-Profile_1.desktop"),
            b"[Desktop Entry]",
        )
        .unwrap();

        let report = copy_profile_ex_report(&src, &dst, &[]);
        assert!(report.copied_cookies, "cookies must still be copied");
        assert!(dst.join("Profile 1/Network/Cookies").is_file());
        assert!(dst.join("Profile 1/Preferences").is_file());
        assert!(!dst.join("Profile 1/Sync Data").exists());
        assert!(!dst.join("Profile 1/Web Applications").exists());
        assert!(!dst.join("Profile 1/WebApps").exists());
        assert!(!dst.join("Profile 1/PreferredApps").exists());
        assert!(!dst.join(".blade-xdg-data").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_profile_preserves_sqlite_wal_and_skips_volatile_shm() {
        let root = std::env::temp_dir().join(format!(
            "blade-copy-wal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(src.join("Default/Network")).unwrap();
        std::fs::write(src.join("Default/Network/Cookies"), b"main-db").unwrap();
        std::fs::write(src.join("Default/Network/Cookies-wal"), b"wal-frames").unwrap();
        std::fs::write(src.join("Default/Network/Cookies-shm"), b"volatile-shm").unwrap();
        std::fs::write(src.join("Default/History"), b"history-db").unwrap();
        std::fs::write(src.join("Default/History-shm"), b"volatile-shm").unwrap();

        let report = copy_profile_ex_report(&src, &dst, &[]);
        assert!(report.copied_cookies);
        assert!(dst.join("Default/Network/Cookies").is_file());
        assert!(dst.join("Default/Network/Cookies-wal").is_file());
        assert!(!dst.join("Default/Network/Cookies-shm").exists());
        assert!(dst.join("Default/History").is_file());
        assert!(!dst.join("Default/History-shm").exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
