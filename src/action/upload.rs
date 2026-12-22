//! Upload readback: proof that a file input holds a file the browser can
//! read. `DOM.setFileInputFiles` accepts any path string, readable or not —
//! under a Flatpak sandbox the page got an empty `File` whose read failed
//! with NotFoundError while the verdict said "uploaded". Split from
//! `perform`.

use std::time::Duration;

use serde_json::{json, Value};

use crate::cdp::CdpSession;
use crate::error::{BladeError, Result};

/// What the readback proved about an upload.
#[derive(Debug, PartialEq)]
pub(super) enum UploadCheck {
    /// The input holds the file at its full size and a read succeeded.
    Delivered,
    /// Neither proven nor disproven; the reason goes into the verdict.
    Unverified(String),
    /// The input holds a file the page cannot use; what it got instead.
    Undelivered(String),
}

const READBACK_JS: &str = include_str!("js/upload_readback.js");

/// Stage first and record names and sizes before handing files to Chrome.
/// The caller owns and releases the remote handle, including on error.
pub(super) async fn deliver(
    cdp: &CdpSession,
    object_id: &str,
    paths: &[String],
) -> Result<UploadCheck> {
    let mut files = Vec::with_capacity(paths.len());
    let mut expected = Vec::with_capacity(paths.len());
    for path in paths {
        let source = std::fs::canonicalize(path)?;
        let size = std::fs::metadata(&source)?.len();
        let handed = crate::browser::upload_path(&source)?;
        let name = handed
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| BladeError::Other("upload requires a UTF-8 file name".into()))?;
        expected.push((name.to_owned(), size));
        files.push(
            handed
                .to_str()
                .ok_or_else(|| BladeError::Other("upload requires a UTF-8 path".into()))?
                .to_owned(),
        );
    }
    cdp.send(
        "DOM.setFileInputFiles",
        Some(json!({
            "objectId":object_id, "files": files,
        })),
    )
    .await?;
    let res = cdp
        .send_with_timeout(
            "Runtime.callFunctionOn",
            Some(json!({
                "objectId": object_id,
                "functionDeclaration": READBACK_JS,
                "arguments": [{"value": expected.len()}],
                "awaitPromise": true,
                "returnByValue": true,
            })),
            Duration::from_secs(5),
        )
        .await;
    // The dispatch already succeeded. An onchange navigation can destroy
    // the execution context before the asynchronous readback completes.
    Ok(match res {
        Ok(res) => judge_files(res.pointer("/result/value"), &expected),
        Err(err) => UploadCheck::Unverified(format!("{err}; inspect before retrying")),
    })
}

fn judge_files(found: Option<&Value>, expected: &[(String, u64)]) -> UploadCheck {
    let Some(count) = found.and_then(|v| v["count"].as_u64()) else {
        return UploadCheck::Unverified("the input could not be read back".into());
    };
    if count == 0 {
        return UploadCheck::Unverified(
            "the input holds no file now (the page may have taken it and cleared the input)".into(),
        );
    }
    if count != expected.len() as u64 {
        return UploadCheck::Unverified(format!(
            "the input holds {count} of {} expected files; inspect before retrying",
            expected.len()
        ));
    }
    let Some(items) = found
        .and_then(|v| v["items"].as_array())
        .filter(|a| a.len() == expected.len())
    else {
        return UploadCheck::Unverified("the file list could not be read back".into());
    };
    for (item, (name, size)) in items.iter().zip(expected) {
        let check = judge(item, name, *size);
        if check != UploadCheck::Delivered {
            return check;
        }
    }
    UploadCheck::Delivered
}

fn judge(found: &Value, name: &str, size: u64) -> UploadCheck {
    let got_name = found["name"].as_str().unwrap_or_default();
    if got_name != name {
        return UploadCheck::Unverified(format!("the input holds \"{got_name}\", not \"{name}\""));
    }
    let got_size = found["size"].as_u64();
    let read = found["read"].as_str().unwrap_or("no result");
    let mut wrong = Vec::new();
    if got_size != Some(size) {
        wrong.push(match got_size {
            Some(got) => format!("the page sees {got} of {size} bytes"),
            None => format!("the page sees an unknown size, not {size} bytes"),
        });
    }
    if read != "ok" {
        wrong.push(format!("reading it fails ({read})"));
    }
    if wrong.is_empty() {
        UploadCheck::Delivered
    } else {
        UploadCheck::Undelivered(format!(
            "the input holds \"{name}\" but {}",
            wrong.join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The live failure (Flathub Chromium, source outside the sandbox): the
    /// input held a zero-byte `note.txt` whose read failed with
    /// NotFoundError, and the verdict still said "uploaded".
    #[test]
    fn an_unreadable_file_in_the_input_is_not_delivered() {
        let sandboxed = json!({"count": 1, "name": "note.txt", "size": 0, "read": "NotFoundError"});
        assert_eq!(
            judge(&sandboxed, "note.txt", 49),
            UploadCheck::Undelivered(
                "the input holds \"note.txt\" but the page sees 0 of 49 bytes; reading it fails (NotFoundError)"
                    .into()
            )
        );
        let truncated = json!({"count": 1, "name": "note.txt", "size": 7, "read": "ok"});
        assert!(matches!(
            judge(&truncated, "note.txt", 49),
            UploadCheck::Undelivered(_)
        ));
        let unreadable =
            json!({"count": 1, "name": "empty.txt", "size": 0, "read": "NotReadableError"});
        assert!(matches!(
            judge(&unreadable, "empty.txt", 0),
            UploadCheck::Undelivered(_)
        ));
    }

    #[test]
    fn a_readable_file_of_the_right_size_is_delivered() {
        let ok = json!({"count": 1, "name": "note.txt", "size": 49, "read": "ok"});
        assert_eq!(judge(&ok, "note.txt", 49), UploadCheck::Delivered);
        let empty = json!({"count": 1, "name": "empty.txt", "size": 0, "read": "ok"});
        assert_eq!(judge(&empty, "empty.txt", 0), UploadCheck::Delivered);
    }

    #[test]
    fn what_the_readback_cannot_see_stays_unverified() {
        let cleared = json!({"count": 0});
        let other = json!({"count": 1, "items":[{"name": "other.png", "size": 3, "read": "ok"}]});
        for (found, why) in [
            (Some(&cleared), "holds no file now"),
            (Some(&other), "holds \"other.png\""),
            (None, "could not be read back"),
        ] {
            match judge_files(found, &[("note.txt".into(), 49)]) {
                UploadCheck::Unverified(note) => assert!(note.contains(why), "{note}"),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn every_uploaded_file_must_be_present_and_readable() {
        let sources = [("first".into(), 4), ("second".into(), 5)];
        let mut got = json!({"count": 2, "items": [
            {"name": "first", "size": 4, "read": "ok"},
            {"name": "second", "size": 5, "read": "ok"}
        ]});
        assert_eq!(judge_files(Some(&got), &sources), UploadCheck::Delivered);
        got["items"][1]["read"] = json!("NotFoundError");
        assert!(
            matches!(judge_files(Some(&got), &sources), UploadCheck::Undelivered(why) if why.contains("second"))
        );
        got["count"] = json!(1);
        assert!(
            matches!(judge_files(Some(&got), &sources), UploadCheck::Unverified(why) if why.contains("1 of 2"))
        );
    }
}
