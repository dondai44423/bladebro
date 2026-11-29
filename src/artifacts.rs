//! Artifact offloading (v2, V10) — big structured output goes to
//! files, not the agent's context window.
//!
//! LLM agents read files natively. A 30KB extract dumped inline
//! costs ~8000 tokens of context; a file path + preview costs ~50.
//! Every large result (eval JSON, extract output, console logs)
//! routes through here: write the file, return the path + a small
//! preview + the total size.
//!
//! Files land in `~/.blade/artifacts/` named
//! `blade-<pid>-<seq>.<ext>` — the pid namespace means two
//! concurrent sessions can never overwrite each other's
//! artifacts (they used to share a bare sequence counter).
//! Each name is claimed with an exclusive create before the
//! write, so a reused pid (containers, wrapped pid counters)
//! skips past an earlier session's files instead of replacing
//! them. Rotation keeps the newest 300 files; older ones are
//! deleted on write.

use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::Result;

static SEQ: AtomicU64 = AtomicU64::new(1);

/// Max artifact files kept in the directory.
const MAX_ARTIFACTS: usize = 300;
/// Total disk budget across the artifacts directory (256 MiB).
const MAX_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;
/// Upper bound on reading a text artifact into RAM for char paging (64 MiB).
const MAX_TEXT_ARTIFACT_READ: u64 = 64 * 1024 * 1024;

/// Write `data` to an artifact file and return its absolute path.
pub fn write_artifact(data: &str, ext: &str) -> Result<String> {
    write_artifact_bytes(data.as_bytes(), ext)
}

/// Write binary `data` to an artifact file and return its absolute path.
/// Used for PDF output (Page.printToPDF bytes) and completed downloads.
pub fn write_artifact_bytes(data: &[u8], ext: &str) -> Result<String> {
    let dir = artifact_dir();
    crate::platform::secure_create_dir_all(&dir)
        .map_err(|e| crate::error::BladeError::Other(format!("artifact dir: {e}")))?;
    let path = write_in(&dir, data, ext)?;
    rotate_artifacts(&dir);
    Ok(path.display().to_string())
}

fn write_in(dir: &std::path::Path, data: &[u8], ext: &str) -> Result<std::path::PathBuf> {
    let path = claim_name(dir, ext)?;
    if let Err(e) = crate::platform::secure_write_file(&path, data) {
        // Release the claimed (still empty) name.
        let _ = std::fs::remove_file(&path);
        return Err(crate::error::BladeError::Other(format!(
            "artifact write: {e}"
        )));
    }
    Ok(path)
}

/// Reserve the next free `blade-<pid>-<seq>` name. SEQ restarts at 1 in
/// every process, so with a reused pid the next name can belong to an
/// earlier session whose path an agent still holds; the atomic write
/// renames over whatever is there. An exclusive create claims the name
/// first (the write then replaces only our own empty placeholder) and
/// a taken name moves on to the next sequence number.
fn claim_name(dir: &std::path::Path, ext: &str) -> Result<std::path::PathBuf> {
    let pid = std::process::id();
    loop {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("blade-{pid}-{seq:04}.{ext}"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(crate::error::BladeError::Other(format!(
                    "artifact write: {e}"
                )))
            }
        }
    }
}

/// Delete the oldest artifacts beyond MAX_ARTIFACTS or MAX_ARTIFACT_BYTES.
/// Best-effort: any error is ignored (rotation is hygiene, not correctness).
fn rotate_artifacts(dir: &std::path::Path) {
    let mut files: Vec<_> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("blade-"))
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                let modified = meta.modified().ok()?;
                Some((e.path(), modified, meta.len()))
            })
            .collect(),
        Err(_) => return,
    };
    let mut total_bytes: u64 = files.iter().map(|(_, _, sz)| *sz).sum();
    if files.len() <= MAX_ARTIFACTS && total_bytes <= MAX_ARTIFACT_BYTES {
        return;
    }
    // Oldest first.
    files.sort_by_key(|(_, m, _)| *m);
    let mut remaining = files.len();
    for (path, _, sz) in &files {
        if remaining <= MAX_ARTIFACTS && total_bytes <= MAX_ARTIFACT_BYTES {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            remaining = remaining.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(*sz);
        }
    }
}

/// Best-effort rotation for `~/.blade/downloads/`: keep at most 100 files and
/// 512 MiB so long-lived sessions do not accumulate unbounded downloads.
pub fn rotate_downloads(dir: &std::path::Path) {
    const MAX_FILES: usize = 100;
    const MAX_BYTES: u64 = 512 * 1024 * 1024;
    let mut files: Vec<_> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                if !meta.is_file() {
                    return None;
                }
                let modified = meta.modified().ok()?;
                Some((e.path(), modified, meta.len()))
            })
            .collect(),
        Err(_) => return,
    };
    let mut total_bytes: u64 = files.iter().map(|(_, _, sz)| *sz).sum();
    if files.len() <= MAX_FILES && total_bytes <= MAX_BYTES {
        return;
    }
    files.sort_by_key(|(_, m, _)| *m);
    let mut remaining = files.len();
    for (path, _, sz) in &files {
        if remaining <= MAX_FILES && total_bytes <= MAX_BYTES {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            remaining = remaining.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(*sz);
        }
    }
}

/// A validated, char-sliced read of an artifact file (shared by the text
/// and JSON read paths).
struct ArtifactChunk {
    canon: std::path::PathBuf,
    chunk: String,
    offset: usize,
    next: usize,
    total: usize,
}

/// Validate the path (inside the artifact dir, text-ish) and slice the
/// requested char range. The restrictions live here once; the text and
/// JSON readers both build their result from this.
fn artifact_path(path: &str) -> Result<std::path::PathBuf> {
    let dir = artifact_dir();
    let dir_canon = dir
        .canonicalize()
        .map_err(|e| crate::error::BladeError::Other(format!("artifact dir: {e}")))?;
    let canon = std::path::Path::new(path).canonicalize().map_err(|e| {
        crate::error::BladeError::Other(format!("artifact not found: {path} ({e})"))
    })?;
    if !canon.starts_with(&dir_canon) {
        return Err(crate::error::BladeError::Other(format!(
            "artifact read refused: {path} is outside the artifacts directory ({}) — use the CLI or any file tool for arbitrary paths",
            dir_canon.display()
        )));
    }
    let ext = canon
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "json" | "txt" | "log" | "csv" | "md" | "html") {
        let size = std::fs::metadata(&canon).map(|m| m.len()).unwrap_or(0);
        return Err(crate::error::BladeError::Other(format!(
            "artifact is binary ({ext}, {size} bytes) — not text: {}",
            canon.display()
        )));
    }
    Ok(canon)
}

fn artifact_chunk(path: &str, offset: usize, limit: usize) -> Result<ArtifactChunk> {
    let canon = artifact_path(path)?;
    if std::fs::metadata(&canon)?.len() > MAX_TEXT_ARTIFACT_READ {
        return Err(crate::error::BladeError::Other(
            "artifact exceeds 64 MiB; read it with a file tool instead".into(),
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&canon)
        .map_err(|e| crate::error::BladeError::Other(format!("artifact read: {e}")))?
        .take(MAX_TEXT_ARTIFACT_READ + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| crate::error::BladeError::Other(format!("artifact read: {e}")))?;
    if bytes.len() as u64 > MAX_TEXT_ARTIFACT_READ {
        return Err(crate::error::BladeError::Other(
            "artifact grew beyond 64 MiB; read it with a file tool instead".into(),
        ));
    }
    let text = String::from_utf8_lossy(&bytes);
    let total = text.chars().count();
    let limit = limit.clamp(1, 200_000);
    let offset = offset.min(total);
    let chunk: String = text.chars().skip(offset).take(limit).collect();
    let next = offset + chunk.chars().count();
    Ok(ArtifactChunk {
        canon,
        chunk,
        offset,
        next,
        total,
    })
}

/// Read a slice of an artifact file — char-addressed (offset/limit in chars).
/// The read-back surface for pure-MCP clients with no filesystem access:
/// `see artifact="<path>"`. Restricted to the artifacts directory (this must
/// not become an arbitrary file reader) and to text-ish files; binary
/// artifacts (png/pdf) are refused with a pointer to the file.
pub fn read_artifact(path: &str, offset: usize, limit: usize) -> Result<String> {
    let c = artifact_chunk(path, offset, limit)?;
    let tail = if c.next >= c.total {
        "end of artifact".to_string()
    } else {
        format!("read more with offset={}", c.next)
    };
    Ok(format!(
        "artifact {} — chars {}..{} of {} ({tail})\n{}",
        c.canon.display(),
        c.offset,
        c.next,
        c.total,
        c.chunk
    ))
}

/// JSON-mode read (W2): each page is itself valid JSON —
/// `see artifact="<path>" format=json offset=N` returns
/// `{path, offset, next_offset, total_chars, data}` with `next_offset`
/// null at the end. A truncated payload is never emitted as a bare page,
/// so clients can parse every page.
pub fn read_artifact_json(path: &str, offset: usize, limit: usize) -> Result<String> {
    let c = artifact_chunk(path, offset, limit)?;
    let next_offset = if c.next >= c.total {
        serde_json::Value::Null
    } else {
        serde_json::json!(c.next)
    };
    Ok(serde_json::json!({
        "path": c.canon.display().to_string(),
        "offset": c.offset,
        "next_offset": next_offset,
        "total_chars": c.total,
        "data": c.chunk,
    })
    .to_string())
}

/// Item-addressed JSON pages. Restrict via the same path/binary gate first.
pub(crate) fn read_artifact_value(path: &str) -> Result<serde_json::Value> {
    let canon = artifact_path(path)?;
    if std::fs::metadata(&canon)?.len() > 32 * 1024 * 1024 {
        return Err(crate::error::BladeError::Other(
            "JSON item reads require <=32 MiB; use char paging or a file tool".into(),
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&canon)?
        .take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err(crate::error::BladeError::Other(
            "artifact grew beyond 32 MiB".into(),
        ));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn read_artifact_items(path: &str, offset: usize, limit: usize) -> Result<String> {
    let canon = artifact_path(path)?;
    let value = read_artifact_value(path)?;
    let rows = value
        .as_array()
        .or_else(|| value.get("items").and_then(|v| v.as_array()))
        .or_else(|| value.get("data").and_then(|v| v.as_array()))
        .or_else(|| value.pointer("/data/items").and_then(|v| v.as_array()))
        .or_else(|| value.pointer("/data/pages").and_then(|v| v.as_array()))
        .or_else(|| value.get("pages").and_then(|v| v.as_array()))
        .or_else(|| {
            // Single-list template extraction objects: `{"products":[...],"__blade_meta":{...}}`.
            let obj = value.as_object()?;
            let mut arrs = obj
                .iter()
                .filter(|(k, _)| !k.starts_with("__blade_"))
                .filter_map(|(_, v)| v.as_array());
            let first = arrs.next()?;
            if arrs.next().is_none() {
                Some(first)
            } else {
                None
            }
        })
        .ok_or_else(|| {
            crate::error::BladeError::Other(
                "items=true requires a JSON array, or an items/data/pages array; use char paging for other shapes"
                    .into(),
            )
        })?;
    let offset = offset.min(rows.len());
    let mut end = offset;
    let mut bytes = 0;
    for row in rows.iter().skip(offset).take(limit.clamp(1, 500)) {
        bytes += serde_json::to_vec(row)?.len();
        if bytes > 200_000 {
            if end == offset {
                return Err(crate::error::BladeError::Other(
                    "one item exceeds 200000 bytes; use char paging or a file tool".into(),
                ));
            }
            break;
        }
        end += 1;
    }
    Ok(serde_json::json!({"path":canon.display().to_string(),"offset":offset,"next_offset":if end < rows.len(){Some(end)}else{None},"total_items":rows.len(),"items":rows[offset..end]}).to_string())
}

/// The artifact directory: `~/.blade/artifacts/`.
pub fn artifact_dir() -> std::path::PathBuf {
    crate::platform::blade_dir().join("artifacts")
}

#[cfg(test)]
mod artifact_tests {
    use super::*;

    /// Names are `blade-<pid>-<seq>` with the sequence restarting at 1 in
    /// every process. A reused pid (containers start at pid 1; pids wrap
    /// after reboots) therefore renamed a new artifact over an earlier
    /// session's file, whose path an agent may still hold.
    #[test]
    fn a_reused_pid_never_overwrites_an_earlier_artifact() {
        let dir = std::env::temp_dir().join(format!("blade-artifact-pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // An earlier process with this pid left the next names behind.
        let pid = std::process::id();
        let next = SEQ.load(Ordering::Relaxed);
        let earlier: Vec<_> = (next..next + 64)
            .map(|seq| dir.join(format!("blade-{pid}-{seq:04}.json")))
            .collect();
        for path in &earlier {
            std::fs::write(path, "earlier").unwrap();
        }
        let written = write_in(&dir, b"new", "json").unwrap();
        for path in &earlier {
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                "earlier",
                "{} was overwritten",
                path.display()
            );
        }
        assert_eq!(std::fs::read_to_string(&written).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// W2: JSON-mode pages are always parseable, the next_offset chain
    /// terminates, and the pages reassemble to the exact payload — the
    /// anti-requirement being "a truncated JSON blob as a bare page".
    #[test]
    fn json_pages_parse_and_terminate() {
        let payload = format!("{{\"k\":\"{}\"}}", "x".repeat(500));
        let path = write_artifact(&payload, "json").unwrap();
        let p1: serde_json::Value =
            serde_json::from_str(&read_artifact_json(&path, 0, 100).unwrap()).unwrap();
        assert_eq!(p1["offset"].as_u64(), Some(0));
        assert_eq!(
            p1["total_chars"].as_u64(),
            Some(payload.chars().count() as u64)
        );
        assert_eq!(p1["data"].as_str().unwrap().chars().count(), 100);
        let next = p1["next_offset"].as_u64().unwrap() as usize;
        assert!(next > 0, "a truncated read must point at the next offset");
        let p2: serde_json::Value =
            serde_json::from_str(&read_artifact_json(&path, next, 200_000).unwrap()).unwrap();
        assert_eq!(p2["next_offset"], serde_json::Value::Null);
        let mut rebuilt = p1["data"].as_str().unwrap().to_string();
        rebuilt.push_str(p2["data"].as_str().unwrap());
        assert_eq!(rebuilt, payload, "pages reassemble to the exact payload");
        // Text mode still renders for the same file.
        let t = read_artifact(&path, 0, 40).unwrap();
        assert!(t.contains("chars 0..40 of"), "{t}");
    }

    #[test]
    fn read_artifact_items_handles_nested_data_and_template_single_arrays() {
        let p_data_items =
            write_artifact(r#"{"data":{"items":[{"id":1},{"id":2}]}}"#, "json").unwrap();
        let r1: serde_json::Value =
            serde_json::from_str(&read_artifact_items(&p_data_items, 0, 10).unwrap()).unwrap();
        assert_eq!(r1["total_items"], 2);
        assert_eq!(r1["items"][1]["id"], 2);

        let p_pages =
            write_artifact(r#"{"data":{"pages":[{"p":1},{"p":2},{"p":3}]}}"#, "json").unwrap();
        let r2: serde_json::Value =
            serde_json::from_str(&read_artifact_items(&p_pages, 1, 1).unwrap()).unwrap();
        assert_eq!(r2["total_items"], 3);
        assert_eq!(r2["next_offset"], 2);
        assert_eq!(r2["items"][0]["p"], 2);

        let p_tpl = write_artifact(
            r#"{"products":[{"sku":"A"},{"sku":"B"}],"__blade_meta":{"count":2}}"#,
            "json",
        )
        .unwrap();
        let r3: serde_json::Value =
            serde_json::from_str(&read_artifact_items(&p_tpl, 0, 10).unwrap()).unwrap();
        assert_eq!(r3["total_items"], 2);
        assert_eq!(r3["items"][0]["sku"], "A");
    }
}
