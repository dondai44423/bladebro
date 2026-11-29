//! The `vision` command parser — `[--marks] [--full-page] [--format png|jpeg|webp] [--quality N] [--ref e5 | --selector CSS]`.

use super::{take_num, take_value};
use crate::error::{BladeError, Result};
use serde_json::{json, Value};

/// Parse `vision` args.
pub(crate) fn parse_vision_args(args: &[String]) -> Result<Value> {
    let mut j = json!({ "marks": false });
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--marks" => j["marks"] = json!(true),
            "--full-page" => j["full_page"] = json!(true),
            "--format" => j["format"] = json!(take_value(args, &mut i, "format")?),
            "--quality" => {
                let q: u64 = take_num(args, &mut i, "quality")?;
                j["quality"] = json!(q);
            }
            "--ref" => j["ref"] = json!(take_value(args, &mut i, "ref")?),
            "--selector" => j["selector"] = json!(take_value(args, &mut i, "selector")?),
            s if s.starts_with("--") => {
                return Err(BladeError::Usage(format!(
                    "unknown flag {s} for vision — see 'bladebro help vision'"
                )))
            }
            s => {
                return Err(BladeError::Usage(format!(
                    "unexpected argument '{s}' for vision — bladebro vision [--marks] [--full-page] [--format png|jpeg|webp]"
                )))
            }
        }
        i += 1;
    }
    Ok(j)
}
