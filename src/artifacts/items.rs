//! Item paging must not materialize a whole result just to return 50 rows.
//! Resolve supported envelopes by borrowing their fields, then retain only
//! the requested range. Count and validate the rest without building a DOM.

use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::Deserializer;
use serde_json::value::RawValue;
use std::collections::BTreeMap;

use crate::error::{BladeError, Result};

type Fields<'a> = BTreeMap<String, &'a RawValue>;

fn array<'a>(fields: &Fields<'a>, key: &str) -> Option<&'a str> {
    fields
        .get(key)
        .map(|v| v.get())
        .filter(|s| s.starts_with('['))
}

fn rows(text: &str) -> Result<&str> {
    if text.starts_with('[') {
        return Ok(text);
    }
    let shape_error = || {
        BladeError::Other(
        "items=true requires a JSON array, or an items/data/pages array; use char paging for other shapes".into(),
    )
    };
    if !text.starts_with('{') {
        return Err(shape_error());
    }
    let fields: Fields = serde_json::from_str(text)?;
    if let Some(s) = array(&fields, "items").or_else(|| array(&fields, "data")) {
        return Ok(s);
    }
    if let Some(data) = fields
        .get("data")
        .map(|v| v.get())
        .filter(|s| s.starts_with('{'))
    {
        let nested: Fields = serde_json::from_str(data)?;
        if let Some(s) = array(&nested, "items").or_else(|| array(&nested, "pages")) {
            return Ok(s);
        }
    }
    if let Some(s) = array(&fields, "pages") {
        return Ok(s);
    }
    // A template can name its list freely. Never guess between lists.
    let mut lists = fields
        .iter()
        .filter(|(key, _)| !key.starts_with("__blade_"))
        .map(|(_, v)| v.get())
        .filter(|s| s.starts_with('['));
    let first = lists.next().ok_or_else(shape_error)?;
    if lists.next().is_some() {
        return Err(shape_error());
    }
    Ok(first)
}

struct Window {
    offset: usize,
    limit: usize,
}

impl<'de> Visitor<'de> for Window {
    type Value = (usize, Vec<&'de RawValue>);

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON array")
    }

    fn visit_seq<A: SeqAccess<'de>>(
        self,
        mut seq: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut total = 0;
        let mut items = Vec::new();
        let mut remaining = 200_000usize;
        while total < self.offset {
            if seq.next_element::<IgnoredAny>()?.is_none() {
                return Ok((total, items));
            }
            total += 1;
        }
        while items.len() < self.limit {
            let Some(row) = seq.next_element::<&RawValue>()? else {
                return Ok((total, items));
            };
            total += 1;
            let Some(left) = remaining.checked_sub(row.get().len()) else {
                if items.is_empty() {
                    return Err(serde::de::Error::custom(
                        "one item exceeds 200000 bytes; use char paging or a file tool",
                    ));
                }
                break;
            };
            remaining = left;
            items.push(row);
        }
        while seq.next_element::<IgnoredAny>()?.is_some() {
            total += 1;
        }
        Ok((total, items))
    }
}

#[derive(serde::Serialize)]
struct Page<'a> {
    path: String,
    offset: usize,
    next_offset: Option<usize>,
    total_items: usize,
    items: Vec<&'a RawValue>,
}

pub(super) fn page(
    path: &std::path::Path,
    bytes: &[u8],
    offset: usize,
    limit: usize,
) -> Result<String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| BladeError::Other(format!("artifact is not UTF-8: {e}")))?;
    let mut de =
        serde_json::Deserializer::from_str(rows(text.trim_start_matches([' ', '\n', '\r', '\t']))?);
    let (total, items) = de.deserialize_seq(Window {
        offset,
        limit: limit.clamp(1, 500),
    })?;
    de.end()?;
    let offset = offset.min(total);
    let next = offset + items.len();
    Ok(serde_json::to_string(&Page {
        path: path.display().to_string(),
        offset,
        next_offset: (next < total).then_some(next),
        total_items: total,
        items,
    })?)
}
