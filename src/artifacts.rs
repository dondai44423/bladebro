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
    rotate_artifacts(&dir, &path);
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

/// Rotation is best effort. A newly returned file is always usable, even
/// with tied timestamps or a single download larger than the disk budget.
fn rotate_artifacts(dir: &std::path::Path, keep: &std::path::Path) {
    rotate(dir, keep, MAX_ARTIFACTS, MAX_ARTIFACT_BYTES, true);
}

pub fn rotate_downloads(dir: &std::path::Path) {
    rotate_downloads_except(dir, std::path::Path::new(""));
}

pub(crate) fn rotate_downloads_except(dir: &std::path::Path, keep: &std::path::Path) {
    rotate(dir, keep, 100, 512 * 1024 * 1024, false);
}

fn rotate(
    dir: &std::path::Path,
    keep: &std::path::Path,
    max_files: usize,
    max_bytes: u64,
    artifacts: bool,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if (artifacts && !name.starts_with("blade-")) || name.ends_with(".crdownload") {
                return None;
            }
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((e.path(), meta.modified().ok()?, meta.len()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, _, size)| size).sum();
    let mut remaining = files.len();
    if remaining <= max_files && total <= max_bytes {
        return;
    }
    files.sort_unstable_by_key(|(_, modified, _)| *modified);
    for (path, _, size) in files {
        if remaining <= max_files && total <= max_bytes {
            break;
        }
        if path != keep && std::fs::remove_file(&path).is_ok() {
            remaining -= 1;
            total -= size;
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

/// Skip a known number of Unicode scalars. At least n bytes are needed
/// for n scalars. Count the largest safe prefix in bulk and advance by
/// the remaining difference, without decoding every preceding character.
fn after_chars(mut text: &str, mut n: usize) -> &str {
    while n > 0 {
        let mut end = n;
        while !text.is_char_boundary(end) {
            end += 1;
        }
        n -= text[..end].chars().count();
        text = &text[end..];
    }
    text
}

// Keep validation strict without counting every prefix again on late
// pages. A valid block is one UTF-8 chunk with no invalid suffix.
fn text_block(bytes: &[u8], base: usize) -> Result<(&str, usize)> {
    let Some(chunk) = bytes.utf8_chunks().next() else {
        return Ok(("", 0));
    };
    if !chunk.invalid().is_empty() {
        return Err(crate::error::BladeError::Other(format!(
            "artifact is not UTF-8 at byte {}",
            base + chunk.valid().len()
        )));
    }
    let text = chunk.valid();
    Ok((text, text.chars().count()))
}

fn text_window(bytes: &[u8], offset: usize, limit: usize) -> Result<(String, usize)> {
    let limit = limit.clamp(1, 200_000);
    if bytes.is_ascii() {
        let start = offset.min(bytes.len());
        let end = (start + limit).min(bytes.len());
        let (text, _) = text_block(&bytes[start..end], start)?;
        return Ok((text.to_owned(), bytes.len()));
    }
    // A CLI or MCP session processes one request at a time. Share this
    // read-only buffer across at most four cores for large non-ASCII files.
    // Small reads stay on the caller's thread. No cached data or offsets
    // survive a change to the file between pages.
    let workers = if bytes.len() < 2 * 1024 * 1024 {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
    };
    std::thread::scope(|scope| {
        let mut jobs = Vec::with_capacity(workers - 1);
        let mut start = 0;
        for i in 1..workers {
            let mut end = (i * bytes.len() / workers).max(start);
            // Split before a leading byte, never inside a scalar.
            while end < bytes.len() && bytes[end] & 0xc0 == 0x80 {
                end += 1;
            }
            let block = &bytes[start..end];
            match std::thread::Builder::new().spawn_scoped(scope, move || text_block(block, start))
            {
                Ok(job) => jobs.push(job),
                Err(e) => {
                    // The caller still owns the entire unassigned suffix.
                    eprintln!("[bladebro] cannot start a text reader ({e}), scanning the remaining bytes on this thread");
                    break;
                }
            }
            start = end;
        }
        let last = text_block(&bytes[start..], start);
        let mut total = 0;
        let mut remaining = limit;
        let mut output = String::new();
        let parts = jobs
            .into_iter()
            .map(|job| job.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        for part in parts.chain(std::iter::once(last)) {
            let (text, count) = part?;
            let skip = offset.saturating_sub(total);
            if skip < count && remaining > 0 {
                let take = remaining.min(count - skip);
                let rest = after_chars(text, skip);
                let end = after_chars(rest, take);
                output.push_str(&rest[..rest.len() - end.len()]);
                remaining -= take;
            }
            total += count;
        }
        Ok((output, total))
    })
}

fn artifact_chunk(path: &str, offset: usize, limit: usize) -> Result<ArtifactChunk> {
    let canon = artifact_path(path)?;
    let size = std::fs::metadata(&canon)?.len();
    if size > MAX_TEXT_ARTIFACT_READ {
        return Err(crate::error::BladeError::Other(
            "artifact exceeds 64 MiB; read it with a file tool instead".into(),
        ));
    }
    let mut bytes = Vec::with_capacity(size as usize + 1);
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
    let (chunk, total) = text_window(&bytes, offset, limit)?;
    let offset = offset.min(total);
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

fn json_bytes(canon: &std::path::Path) -> Result<Vec<u8>> {
    let size = std::fs::metadata(canon)?.len();
    if size > 32 * 1024 * 1024 {
        return Err(crate::error::BladeError::Other(
            "JSON item reads require <=32 MiB; use char paging or a file tool".into(),
        ));
    }
    let mut bytes = Vec::with_capacity(size as usize + 1);
    std::fs::File::open(canon)?
        .take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err(crate::error::BladeError::Other(
            "artifact grew beyond 32 MiB".into(),
        ));
    }
    Ok(bytes)
}

pub(crate) fn read_artifact_value(path: &str) -> Result<serde_json::Value> {
    Ok(serde_json::from_slice(&json_bytes(&artifact_path(path)?)?)?)
}

pub fn read_artifact_items(path: &str, offset: usize, limit: usize) -> Result<String> {
    let canon = artifact_path(path)?;
    let bytes = json_bytes(&canon)?;
    items::page(&canon, &bytes, offset, limit)
}

mod items;

pub fn artifact_dir() -> std::path::PathBuf {
    crate::platform::blade_dir().join("artifacts")
}

#[cfg(test)]
mod artifact_tests {
    use super::*;

    #[test]
    fn rotation_keeps_the_returned_file_and_incomplete_downloads() {
        let dir = std::env::temp_dir().join(format!("blade-rotation-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let keep = dir.join("new.pdf");
        let old = dir.join("old.pdf");
        let partial = dir.join("working.crdownload");
        for file in [&keep, &old, &partial] {
            std::fs::write(file, b"larger than the test budget").unwrap();
        }
        rotate(&dir, &keep, 1, 10, false);
        assert!(keep.exists() && partial.exists() && !old.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn text_pages_cross_multibyte_boundaries_and_validate_the_entire_file() {
        // None of the quarter points is on a UTF-8 boundary.
        let count = 524_289;
        let text = "🍒".repeat(count);
        for middle in [count / 4, count / 2, count * 3 / 4] {
            let (slice, total) = text_window(text.as_bytes(), middle - 3, 9).unwrap();
            assert_eq!((slice, total), ("🍒".repeat(9), count));
        }
        assert_eq!(
            text_window(text.as_bytes(), usize::MAX, 0).unwrap(),
            (String::new(), count)
        );
        assert_eq!(text_window(b"abc", 2, usize::MAX).unwrap(), ("c".into(), 3));
        let mut broken = text.into_bytes();
        broken.pop();
        let err = text_window(&broken, 0, 2).unwrap_err();
        let bad_offset = broken.len() - 3;
        assert!(err.to_string().contains(&bad_offset.to_string()), "{err}");
        broken.fill(0x80);
        assert!(text_window(&broken, 0, 2).is_err());
    }

    #[test]
    fn pages_preserve_unicode_offsets_and_exact_json_numbers() {
        let text = "α🍒e\u{301}東京abc".repeat(2000);
        for n in [0, 1, 2, 3, 4, 50, 6789, text.chars().count()] {
            assert_eq!(
                after_chars(&text, n),
                text.chars().skip(n).collect::<String>()
            );
        }
        let path = write_artifact(" [0, 1234567890123456789012345, \"a,b\", []]", "json").unwrap();
        let page = read_artifact_items(&path, 1, 2).unwrap();
        assert!(page.contains("1234567890123456789012345"), "{page}");
        let page: serde_json::Value = serde_json::from_str(&page).unwrap();
        assert_eq!(page["next_offset"], 3);
        assert_eq!(page["total_items"], 4);
        let end: serde_json::Value =
            serde_json::from_str(&read_artifact_items(&path, usize::MAX, 1).unwrap()).unwrap();
        assert_eq!(end["offset"], 4);
        assert!(end["next_offset"].is_null());
    }

    #[test]
    fn row_byte_cap_does_not_drop_the_overflowing_item_or_hide_bad_json() {
        let payload = format!("[1,\"{}\",3]", "a".repeat(199_998));
        let path = write_artifact(&payload, "json").unwrap();
        for offset in 0..2 {
            let page: serde_json::Value =
                serde_json::from_str(&read_artifact_items(&path, offset, 5).unwrap()).unwrap();
            assert_eq!(page["next_offset"], offset + 1);
            assert_eq!(page["total_items"], 3);
        }
        for invalid in [r#"{"a":[1],"b":[2]}"#, "[1,2,]", "[1] extra"] {
            let file = write_artifact(invalid, "json").unwrap();
            assert!(read_artifact_items(&file, 0, 1).is_err());
        }
    }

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
        assert_eq!(
            read_artifact_value(&p_data_items).unwrap()["data"]["items"][0]["id"],
            1
        );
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
