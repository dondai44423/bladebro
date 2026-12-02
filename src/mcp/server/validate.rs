//! Validate supplied fields before navigation or input can change the page.
//! Clients may skip schema validation; wrong types must never become defaults.

use serde_json::Value;

use crate::error::{BladeError, Result};

pub(super) fn fields(args: &Value, tool: &str) -> Result<()> {
    if !args.is_object() {
        return Err(BladeError::Usage(format!(
            "{tool} arguments must be an object"
        )));
    }
    let strings: &[&str] = match tool {
        "see" => &[
            "mode", "filter", "find", "extract", "logs", "scope", "artifact", "format", "sort",
            "url", "block", "save_as",
        ],
        "vision" => &["format", "ref", "selector"],
        _ => &[
            "action",
            "ref",
            "text",
            "label",
            "selector",
            "role",
            "key",
            "press",
            "url",
            "js",
            "option",
            "expect",
            "message",
            "prompt_text",
            "submit",
            "condition",
            "format",
            "path",
            "block",
            "next",
            "sort",
            "extract",
            "button",
            "direction",
            "to_ref",
            "to_selector",
            "to_text",
            "to_label",
            "save_as",
        ],
    };
    for key in strings {
        if args.get(key).is_some_and(|v| !v.is_string()) {
            return Err(BladeError::Usage(format!("{tool} {key} must be a string")));
        }
    }
    for key in [
        "optional",
        "slim",
        "accept",
        "content",
        "landscape",
        "printBackground",
        "clear",
        "preview",
        "items",
        "changes",
        "body",
        "double",
        "append",
        "full_page",
    ] {
        if args.get(key).is_some_and(|v| !v.is_boolean()) {
            return Err(BladeError::Usage(format!("{tool} {key} must be a boolean")));
        }
    }
    for key in [
        "nth",
        "budget",
        "limit",
        "offset",
        "max",
        "click_count",
        "quality",
    ] {
        if let Some(value) = args.get(key) {
            let valid = value.as_u64().is_some_and(|n| match key {
                "nth" => n > 0,
                "click_count" => (1..=3).contains(&n),
                "quality" => (1..=100).contains(&n),
                _ => true,
            });
            if !valid {
                return Err(BladeError::Usage(format!(
                    "{tool} {key} must be {}",
                    match key {
                        "nth" => "a positive (1-based) integer",
                        "click_count" => "an integer 1-3",
                        "quality" => "an integer 1-100",
                        _ => "a non-negative integer",
                    }
                )));
            }
        }
    }
    for key in ["dx", "dy"] {
        if args.get(key).is_some_and(|v| v.as_i64().is_none()) {
            return Err(BladeError::Usage(format!(
                "{tool} {key} must be an integer"
            )));
        }
    }
    for key in ["x", "y", "to_x", "to_y", "scale"] {
        if args
            .get(key)
            .is_some_and(|v| v.as_f64().is_none_or(|n| !n.is_finite()))
        {
            return Err(BladeError::Usage(format!(
                "{tool} {key} must be a finite number"
            )));
        }
    }
    if args.get("x").is_some() != args.get("y").is_some() {
        return Err(BladeError::Usage(
            "coordinate addressing requires both x and y".into(),
        ));
    }
    if args.get("to_x").is_some() != args.get("to_y").is_some() {
        return Err(BladeError::Usage(
            "destination coordinates require both to_x and to_y".into(),
        ));
    }
    if let Some(mods) = args.get("modifiers") {
        let arr = mods.as_array().ok_or_else(|| {
            BladeError::Usage(format!("{tool} modifiers must be an array of strings"))
        })?;
        for m in arr {
            let s = m.as_str().ok_or_else(|| {
                BladeError::Usage(format!("{tool} modifiers entries must be strings"))
            })?;
            if !matches!(
                s.to_ascii_lowercase().as_str(),
                "alt" | "option" | "control" | "ctrl" | "meta" | "cmd" | "command" | "shift"
            ) {
                return Err(BladeError::Usage(format!(
                    "unknown modifier '{s}' (use Alt, Control, Meta, or Shift)"
                )));
            }
        }
    }
    if let Some(paths) = args.get("paths") {
        let arr = paths.as_array().ok_or_else(|| {
            BladeError::Usage(format!("{tool} paths must be an array of file paths"))
        })?;
        if arr.is_empty() {
            return Err(BladeError::Usage(format!(
                "{tool} paths must be a non-empty array"
            )));
        }
        for p in arr {
            if p.as_str().is_none_or(|s| s.trim().is_empty()) {
                return Err(BladeError::Usage(format!(
                    "{tool} paths entries must be non-empty strings"
                )));
            }
        }
    }
    if let Some(block) = args
        .get("block")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        crate::page::intercept::InterceptState::parse_classes_strict(block)
            .map_err(BladeError::Usage)?;
    }
    for key in ["steps", "then", "else"] {
        if args.get(key).is_some_and(|v| !v.is_array()) {
            return Err(BladeError::Usage(format!(
                "{tool} {key} must be an array of steps"
            )));
        }
    }
    if args.get("template").is_some_and(|v| !v.is_object()) {
        return Err(BladeError::Usage(format!(
            "{tool} template must be an object"
        )));
    }
    if args.get("timeout").is_some() {
        super::run::resolve_wait_timeout(args, 10)?;
    }
    Ok(())
}

pub(crate) fn act(args: &Value) -> Result<()> {
    if args.get("then").is_some() || args.get("else").is_some() {
        return Err(BladeError::Usage(
            "then/else branching is only supported in run (if / wait+else), not standalone act"
                .into(),
        ));
    }
    act_fields(args)?;
    if args.get("action").and_then(Value::as_str) == Some("batch") {
        sequence(args, "steps", true, 0, &mut 0)?;
    }
    Ok(())
}

fn act_fields(args: &Value) -> Result<()> {
    fields(args, "act")?;
    let action = args.get("action").and_then(Value::as_str).unwrap_or("");
    if !crate::action::ACT_ACTIONS.contains(&action)
        && !matches!(action, "state" | "cookies" | "set-cookie")
    {
        return Err(BladeError::Usage(crate::action::unknown_action_message(
            action,
        )));
    }
    for key in ["filter", "scope"] {
        if args.get(key).is_some() {
            return Err(BladeError::Usage(format!(
                "{key} is a see option, not supported on act {action} — use see(url=..., {key}=...) to navigate and read in one call"
            )));
        }
    }
    if action == "paginate" {
        if args
            .get("next")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err(BladeError::Usage(
                "paginate requires next=CSS or text=Next".into(),
            ));
        }
        if args
            .get("max")
            .and_then(Value::as_u64)
            .is_some_and(|n| !(1..=100).contains(&n))
        {
            return Err(BladeError::Usage("paginate max must be 1-100".into()));
        }
        let kind = args
            .get("extract")
            .and_then(Value::as_str)
            .unwrap_or("auto");
        if !matches!(kind, "auto" | "json" | "links" | "forms") {
            return Err(BladeError::Usage(
                "paginate extract must be auto|json|links|forms".into(),
            ));
        }
        if kind == "json" && args.get("template").is_none_or(|v| !v.is_object()) {
            return Err(BladeError::Usage(
                "paginate extract=json requires template".into(),
            ));
        }
    }
    if action == "type" && args.get("text").is_none() {
        return Err(BladeError::Usage(
            "type requires text (use clear to empty a field, or text=\"\" explicitly)".into(),
        ));
    }
    if action == "press"
        && args
            .get("key")
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err(BladeError::Usage(
            "press requires key (e.g. Enter, Tab, Control+a)".into(),
        ));
    }
    if action == "fill" {
        fill(args)?;
    }
    for key in ["key", "press"] {
        if let Some(key) = args
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            crate::action::validate_key(key)?;
        }
    }
    if args.get("then").is_some() {
        return Err(BladeError::Usage(format!(
            "then is only supported on action=\"if\" in run, not on action=\"{action}\""
        )));
    }
    if args.get("else").is_some() && action != "wait" {
        return Err(BladeError::Usage(format!(
            "else is only supported on action=\"if\" or \"wait\" in run, not on action=\"{action}\""
        )));
    }
    if let Some(button) = args
        .get("button")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if !matches!(
            button.to_ascii_lowercase().as_str(),
            "left" | "right" | "middle"
        ) {
            return Err(BladeError::Usage(format!(
                "unknown button '{button}' (use left, right, or middle)"
            )));
        }
    }
    if let Some(dir) = args
        .get("direction")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if !matches!(
            dir.to_ascii_lowercase().as_str(),
            "up" | "down" | "left" | "right" | "top" | "bottom" | "into-view"
        ) {
            return Err(BladeError::Usage(format!(
                "unknown scroll direction '{dir}' (use up, down, left, right, top, bottom, or into-view)"
            )));
        }
    }
    match action {
        "wait" => {
            let (condition, _) = super::run::condition_from_args(args, "settle")?;
            if condition == "settle"
                && args
                    .get("else")
                    .and_then(Value::as_array)
                    .is_some_and(|s| !s.is_empty())
            {
                return Err(BladeError::Usage(
                    "wait else: 'else' needs a real condition; 'settle' always succeeds".into(),
                ));
            }
        }
        "eval" => require_nonempty(args, "js", "eval")?,
        "navigate" => require_nonempty(args, "url", "navigate")?,
        "upload" => {
            if !nonempty(args, "text") && args.get("paths").is_none() {
                return Err(BladeError::Usage(
                    "upload requires text (file path) or paths (array of file paths)".into(),
                ));
            }
        }
        "select" if args.get("option").is_none() && args.get("text").is_none() => {
            return Err(BladeError::Usage(
                "select requires option (text or value; empty string is allowed)".into(),
            ));
        }
        "extract" | "paginate" => {
            let mut read = args.clone();
            if read.get("extract").is_none() {
                read["extract"] = serde_json::json!("auto");
            }
            see(&read)?;
        }
        "state" | "open-tab" | "close-tab" | "switch-tab" | "save" | "load" | "cookies"
        | "set-cookie" => {
            let mut op = args.clone();
            if action != "state" && op.get("op").is_none() {
                op["op"] = serde_json::json!(action);
            }
            state(&op)?;
        }
        _ => {}
    }
    if action == "upload" {
        if !["ref", "selector", "label"]
            .iter()
            .any(|k| nonempty(args, k))
        {
            return Err(BladeError::Usage(
                "upload requires ref, selector, or label (the file input)".into(),
            ));
        }
    } else if action == "drag" {
        let has_from = ["ref", "text", "label", "selector"]
            .iter()
            .any(|k| nonempty(args, k))
            || args.get("x").is_some();
        let has_to = ["to_ref", "to_text", "to_label", "to_selector"]
            .iter()
            .any(|k| nonempty(args, k))
            || args.get("to_x").is_some();
        if !has_from || !has_to {
            return Err(BladeError::Usage(
                "drag requires a source (ref/text/label/selector or x+y) and a destination (to_ref/to_text/to_label/to_selector or to_x+to_y)"
                    .into(),
            ));
        }
    } else if matches!(action, "check" | "uncheck") {
        if !["ref", "label", "selector", "text"]
            .iter()
            .any(|k| nonempty(args, k))
        {
            return Err(BladeError::Usage(format!(
                "{action} requires ref, label, selector, or text"
            )));
        }
    } else if matches!(action, "type" | "clear" | "select" | "read") {
        if !["ref", "label", "selector"]
            .iter()
            .any(|k| nonempty(args, k))
        {
            return Err(BladeError::Usage(format!(
                "{action} requires ref, label or selector"
            )));
        }
    } else if matches!(action, "click" | "hover")
        && !["ref", "text", "label", "selector"]
            .iter()
            .any(|k| nonempty(args, k))
        && !(action == "click" && args.get("x").is_some())
    {
        return Err(BladeError::Usage(format!(
            "{action} requires ref, text, label or selector{}",
            if action == "click" {
                ", or x and y"
            } else {
                ""
            }
        )));
    }
    if action == "dialog"
        && args.get("expect").and_then(Value::as_str).is_some_and(|s| {
            !matches!(
                s,
                "" | "alert" | "confirm" | "prompt" | "beforeunload" | "any" | "clear"
            )
        })
    {
        return Err(BladeError::Usage(
            "dialog expect must be alert|confirm|prompt|beforeunload|any|clear".into(),
        ));
    }
    if args
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|s| !matches!(s, "" | "text" | "json"))
    {
        return Err(BladeError::Usage("format must be text or json".into()));
    }
    Ok(())
}

pub(super) fn fill(args: &Value) -> Result<()> {
    fields(args, "fill")?;
    let fields = args
        .get("fields")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| BladeError::Usage("fill requires a non-empty fields array".into()))?;
    for (i, field) in fields.iter().enumerate() {
        let prefix = format!("fill field {}", i + 1);
        self::fields(field, &prefix)?;
        if !["ref", "label", "selector"].iter().any(|k| {
            field
                .get(k)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
        }) {
            return Err(BladeError::Usage(format!(
                "{prefix} requires ref, label or selector"
            )));
        }
        if field.get("check").is_some_and(|v| !v.is_boolean()) {
            return Err(BladeError::Usage(format!(
                "{prefix}: check must be a boolean"
            )));
        }
        if ["text", "option", "check"]
            .iter()
            .filter(|k| field.get(**k).is_some())
            .count()
            > 1
        {
            return Err(BladeError::Usage(format!(
                "{prefix}: supply only one of text, option or check"
            )));
        }
    }
    Ok(())
}

pub(crate) fn see(args: &Value) -> Result<()> {
    fields(args, "see")?;
    if args.get("preview").and_then(Value::as_bool) == Some(true)
        && args.get("extract").and_then(Value::as_str) != Some("auto")
    {
        return Err(BladeError::Usage(
            "preview=true requires extract=auto".into(),
        ));
    }
    if args.get("items").and_then(Value::as_bool) == Some(true) && !nonempty(args, "artifact") {
        return Err(BladeError::Usage(
            "items=true requires artifact=path".into(),
        ));
    }
    if args.get("changes").and_then(Value::as_bool) == Some(true)
        && ["extract", "logs", "artifact", "scope", "find"]
            .iter()
            .any(|k| nonempty(args, k))
    {
        return Err(BladeError::Usage(
            "changes=true is a model delta read; omit extract/logs/artifact/scope/find".into(),
        ));
    }
    // handle_see answers mode/logs BEFORE extract and extract before
    // find/scope, so these pairs silently dropped one side (format=json then
    // came back as markdown/log text). One read per call; say which.
    if nonempty(args, "artifact") {
        if let Some(key) = ["url", "extract", "logs", "find", "scope"]
            .into_iter()
            .find(|k| nonempty(args, k))
        {
            return Err(BladeError::Usage(format!(
                "artifact= cannot be combined with {key}=; split into two see calls"
            )));
        }
    }
    let mode_val = args.get("mode").and_then(Value::as_str).unwrap_or("");
    if matches!(mode_val, "content" | "outline") {
        if let Some(key) = ["logs", "find"].into_iter().find(|k| nonempty(args, k)) {
            return Err(BladeError::Usage(format!(
                "mode={mode_val} and {key}= are separate reads; split into two see calls"
            )));
        }
    }
    if nonempty(args, "extract") {
        let mode = args.get("mode").and_then(Value::as_str).unwrap_or("");
        if matches!(mode, "model" | "content" | "outline") {
            return Err(BladeError::Usage(format!(
                "extract= and mode={mode} are separate reads; drop mode for the extract, or split into two see calls"
            )));
        }
        if let Some(key) = ["logs", "find", "scope"]
            .into_iter()
            .find(|k| nonempty(args, k))
        {
            return Err(BladeError::Usage(format!(
                "extract= and {key}= are separate reads and one would be ignored; split into two see calls"
            )));
        }
    }
    if args.get("format").and_then(Value::as_str) == Some("json")
        && !nonempty(args, "extract")
        && !nonempty(args, "artifact")
        && !nonempty(args, "logs")
        && !nonempty(args, "find")
        && args.get("changes").and_then(Value::as_bool) != Some(true)
    {
        return Err(BladeError::Usage(
            "format=json applies to extract=, artifact=, changes=true, find= or logs=; this mode returns text"
                .into(),
        ));
    }
    if let Some(sort) = args.get("sort").and_then(Value::as_str) {
        if !matches!(
            sort,
            "confidence" | "top" | "new" | "controversial" | "old" | "qa"
        ) {
            return Err(BladeError::Usage(
                "sort must be confidence|top|new|controversial|old|qa".into(),
            ));
        }
        if args.get("extract").and_then(Value::as_str) != Some("auto") {
            return Err(BladeError::Usage(
                "sort requires extract=auto on a Reddit post".into(),
            ));
        }
    }
    for (key, choices) in [
        ("mode", "model|content|outline"),
        ("extract", "auto|json|links|forms"),
        ("logs", "console|network|xhr"),
        ("format", "text|json"),
    ] {
        if let Some(value) = args
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            // Older CLI parsers use this internal sentinel alongside the
            // real extract field. Preserve that path without accepting typos.
            if key == "mode"
                && value == "extract"
                && args
                    .get("extract")
                    .and_then(Value::as_str)
                    .is_some_and(|s| matches!(s, "auto" | "json" | "links" | "forms"))
            {
                continue;
            }
            if !choices.split('|').any(|c| c == value) {
                return Err(BladeError::Usage(format!(
                    "unknown {key}: {value} (use {choices})"
                )));
            }
        }
    }
    if args.get("extract").and_then(Value::as_str) == Some("json") {
        let template = args
            .get("template")
            .ok_or_else(|| BladeError::Usage("extract=json requires template".into()))?;
        super::extract::template_extract_expr(template, 1)?;
    }
    Ok(())
}

fn nonempty(args: &Value, key: &str) -> bool {
    args.get(key)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn require_nonempty(args: &Value, key: &str, context: &str) -> Result<()> {
    if nonempty(args, key) {
        Ok(())
    } else {
        Err(BladeError::Usage(format!("{context} requires {key}")))
    }
}

pub(crate) fn state(args: &Value) -> Result<()> {
    fields(args, "state")?;
    for key in [
        "op",
        "name",
        "value",
        "domain",
        "path",
        "sameSite",
        "target_id",
        "mode",
        "classes",
    ] {
        if args.get(key).is_some_and(|v| !v.is_string()) {
            return Err(BladeError::Usage(format!("state {key} must be a string")));
        }
    }
    for key in ["secure", "httpOnly"] {
        if args.get(key).is_some_and(|v| !v.is_boolean()) {
            return Err(BladeError::Usage(format!("state {key} must be a boolean")));
        }
    }
    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
    if !crate::mcp::tools::STATE_OPS.contains(&op) {
        return Err(BladeError::Usage(format!(
            "unknown state op: {op}; use {}",
            crate::mcp::tools::STATE_OPS.join("|")
        )));
    }
    if matches!(op, "set-cookie" | "del-cookie" | "save" | "load") {
        require_nonempty(args, "name", op)?;
    }
    if matches!(op, "set-ls" | "set-ss" | "rm-ls" | "rm-ss") && args.get("name").is_none() {
        return Err(BladeError::Usage(format!(
            "{op} requires name (empty key is allowed)"
        )));
    }
    if matches!(op, "set-cookie" | "set-ls" | "set-ss") && args.get("value").is_none() {
        return Err(BladeError::Usage(format!(
            "{op} requires value (empty string is allowed)"
        )));
    }
    if matches!(op, "close-tab" | "switch-tab") {
        require_nonempty(args, "target_id", op)?;
    }
    if args
        .get("sameSite")
        .and_then(Value::as_str)
        .is_some_and(|s| !matches!(s, "Strict" | "Lax" | "None"))
    {
        return Err(BladeError::Usage("sameSite must be Strict|Lax|None".into()));
    }
    if op == "compress"
        && args
            .get("mode")
            .or_else(|| args.get("value"))
            .and_then(Value::as_str)
            .is_some_and(|s| !matches!(s, "" | "on" | "off" | "status"))
    {
        return Err(BladeError::Usage(
            "compress mode must be on|off|status".into(),
        ));
    }
    if op == "block" {
        if let Some(classes) = args
            .get("classes")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            crate::page::intercept::InterceptState::parse_classes_strict(classes)
                .map_err(BladeError::Usage)?;
        }
    }
    Ok(())
}

pub(crate) fn vision(args: &Value) -> Result<()> {
    fields(args, "vision")?;
    if args.get("marks").is_some_and(|v| !v.is_boolean()) {
        return Err(BladeError::Usage("vision marks must be a boolean".into()));
    }
    if let Some(fmt) = args
        .get("format")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if !matches!(
            fmt.to_ascii_lowercase().as_str(),
            "png" | "jpeg" | "jpg" | "webp"
        ) {
            return Err(BladeError::Usage(format!(
                "unknown vision format '{fmt}' (use png, jpeg, or webp)"
            )));
        }
    }
    if args.get("full_page").and_then(Value::as_bool) == Some(true)
        && (nonempty(args, "ref") || nonempty(args, "selector"))
    {
        return Err(BladeError::Usage(
            "vision full_page=true cannot be combined with ref/selector crop".into(),
        ));
    }
    Ok(())
}

pub(crate) fn run(args: &Value) -> Result<()> {
    fields(args, "run")?;
    if args
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|s| !matches!(s, "" | "text" | "json"))
    {
        return Err(BladeError::Usage("run format must be text or json".into()));
    }
    sequence(args, "steps", false, 0, &mut 0)
}

// Validate the complete static plan before its first effect, including branches
// that may not run. Bounds protect the async recursive executor's stack/work.
fn sequence(args: &Value, key: &str, batch: bool, depth: usize, count: &mut usize) -> Result<()> {
    if depth > 32 {
        return Err(BladeError::Usage("step nesting exceeds 32 levels".into()));
    }
    let steps = args
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| BladeError::Usage(format!("requires {key} array")))?;
    if batch && steps.is_empty() {
        return Err(BladeError::Usage("batch requires at least one step".into()));
    }
    for (i, step) in steps.iter().enumerate() {
        *count += 1;
        if *count > 1000 {
            return Err(BladeError::Usage("plan exceeds 1000 steps".into()));
        }
        let check = || -> Result<()> {
            fields(step, "step")?;
            let action = step.get("action").and_then(Value::as_str).unwrap_or("");
            match action {
                "if" | "while" if !batch => {
                    if action == "while" {
                        super::run::while_condition(step)?;
                    } else {
                        super::run::condition_from_args(step, "settle")?;
                    }
                    if action == "while"
                        && step
                            .get("max")
                            .and_then(Value::as_u64)
                            .is_some_and(|n| n > 100)
                    {
                        return Err(BladeError::Usage("while max must be 0-100".into()));
                    }
                    if action == "while" && step.get("steps").is_none() {
                        return Err(BladeError::Usage("while requires steps array".into()));
                    }
                    Ok(())
                }
                "see" => see(step),
                "js" if !batch => {
                    let mut eval = step.clone();
                    eval["action"] = serde_json::json!("eval");
                    if eval.get("js").is_none() {
                        eval["js"] = step.get("text").cloned().unwrap_or(Value::Null);
                    }
                    act_fields(&eval)
                }
                "batch" if batch => Err(BladeError::Usage(
                    "batch steps cannot nest batch; use run".into(),
                )),
                _ => act_fields(step),
            }
        };
        check().map_err(|e| BladeError::Usage(format!("step {}: {e}", i + 1)))?;
        for child in ["then", "else", "steps"] {
            if step.get(child).is_some() {
                sequence(
                    step,
                    child,
                    batch || step["action"] == "batch",
                    depth + 1,
                    count,
                )
                .map_err(|e| BladeError::Usage(format!("step {} {child}: {e}", i + 1)))?;
            }
        }
    }
    Ok(())
}

pub(super) fn tool_call(params: &Value) -> Result<()> {
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    match params.get("name").and_then(Value::as_str).unwrap_or("") {
        "act" => act(&args),
        "see" => see(&args),
        "state" => state(&args),
        "run" => run(&args),
        "vision" => vision(&args),
        name => Err(BladeError::Usage(format!(
            "unknown tool: {name}; use act|see|state|run|vision"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn all_plans_validate_before_their_first_effect() {
        let effect = json!({"action":"eval","js":"window.count++"});
        for bad in [
            json!(null),
            json!({"action":"type","ref":"e1","text":7}),
            json!({"action":"wait","condition":"js"}),
            json!({"action":"if","condition":"js","js":"true","then":[{"action":"clik"}]}),
            json!({"action":"while","condition":"js","js":"true","max":101,"steps":[]}),
            json!({"action":"state","op":"set-ls","name":"key"}),
            json!({"action":"extract","extract":"json","template":{"items":{"container":"li","fields":[]}}}),
            json!({"action":"extract","extract":"json","template":{"items":{"container":"li","fields":{"name":{"sel":"","raw":"false"}}}}}),
        ] {
            assert!(run(&json!({"steps":[effect,bad]})).is_err(), "{bad}");
        }
        assert!(act(
            &json!({"action":"batch","steps":[effect,{"action":"batch","steps":[effect]}]})
        )
        .is_err());
        assert!(run(&json!({"steps":[{"action":"batch","steps":[effect]}]})).is_ok());
    }

    #[test]
    fn recursive_plans_and_iteration_counts_are_bounded() {
        let mut step = json!({"action":"eval","js":"1"});
        for _ in 0..34 {
            step = json!({"action":"if","js":"true","then":[step]});
        }
        assert!(run(&json!({"steps":[step]}))
            .unwrap_err()
            .to_string()
            .contains("nesting"));
        let steps = vec![json!({"action":"eval","js":"1"}); 1001];
        assert!(run(&json!({"steps":steps}))
            .unwrap_err()
            .to_string()
            .contains("1000"));
        assert!(
            run(&json!({"steps":[{"action":"while","js":"false","max":100,"steps":[]}]})).is_ok()
        );
    }

    #[test]
    fn supplied_timeouts_and_mutation_values_never_become_defaults() {
        for action in ["download", "collect", "dialog", "wait"] {
            for timeout in [
                json!(-1),
                json!(1.5),
                json!("10"),
                json!(3601),
                json!(u64::MAX),
            ] {
                assert!(act(&json!({"action":action,"timeout":timeout})).is_err());
            }
        }
        assert!(state(&json!({"op":"set-ls","name":"","value":""})).is_ok());
        assert!(
            state(&json!({"op":"set-cookie","name":"session","value":"","sameSite":"Lax"})).is_ok()
        );
        assert!(state(&json!({"op":"set-cookie","name":"session","value":false})).is_err());
        assert!(vision(&json!({"marks":"false"})).is_err());
        assert!(tool_call(&json!({"name":"unknown"})).is_err());
        assert!(tool_call(&json!({"name":"see","arguments":null})).is_err());
    }

    #[test]
    fn invalid_input_cannot_silently_become_a_default() {
        for args in [
            json!({"action":"type","label":"Name","text":["oops"]}),
            json!({"action":"type","label":"Name"}),
            json!({"action":"click","selector":true}),
            json!({"action":"click","nth":0}),
            json!({"action":"click","x":1}),
            json!({"action":"click","x":"1","y":2}),
            json!({"action":"press","key":""}),
            json!({"action":"type","ref":"e1","text":"query","press":"Control+"}),
            json!({"action":"clik","url":"https://example.com"}),
            json!({"action":"fill","fields":[{"label":"Name","text":"good"},{"label":"Later","text":false}]}),
            json!({"action":"fill","fields":[]}),
            json!({"action":"fill","submit":true,"fields":[{"label":"Name","text":"good"}]}),
        ] {
            assert!(act(&args).is_err(), "{args}");
        }
    }

    #[test]
    fn while_without_an_exit_test_is_rejected_before_effects() {
        // No condition/text/js/selector used to default to an empty element
        // needle, which every visible element matches: the body ran `max`
        // times with no exit test after the earlier steps had already run.
        let effect = json!({"action":"eval","js":"window.count++"});
        let loop_ = json!({"action":"while","steps":[{"action":"click","text":"Load more"}]});
        let err = run(&json!({"steps":[effect, loop_]}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("step 2") && err.contains("while"), "{err}");
        let nested = json!({"action":"if","js":"true","then":[loop_]});
        assert!(run(&json!({"steps":[effect, nested]})).is_err());
        for ok in [
            json!({"action":"while","text":"Load more","steps":[]}),
            json!({"action":"while","condition":"element","text":"Load more","steps":[]}),
            json!({"action":"while","selector":".more","steps":[]}),
            json!({"action":"while","js":"window.more","steps":[]}),
            json!({"action":"while","condition":"settle","max":3,"steps":[]}),
        ] {
            assert!(run(&json!({"steps":[ok]})).is_ok(), "{ok}");
        }
    }

    #[test]
    fn upload_requires_the_addressing_its_handler_resolves() {
        let upload_missing = json!({"action":"upload","text":"cv.pdf"});
        assert!(act(&upload_missing).is_err());
        let err = run(&json!({"steps":[{"action":"eval","js":"window.count++"}, upload_missing]}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("ref, selector, or label"), "{err}");
        assert!(act(&json!({"action":"upload","label":"Resume","text":"cv.pdf"})).is_ok());
        assert!(
            act(&json!({"action":"upload","selector":"input[type=file]","text":"cv.pdf"})).is_ok()
        );
        assert!(act(&json!({"action":"upload","ref":"e3","paths":["a.pdf","b.pdf"]})).is_ok());
    }

    #[test]
    fn extract_cannot_combine_with_a_read_that_replaces_or_drops_it() {
        // handle_see answers mode/logs before extract, and extract before
        // find/scope: format=json returned markdown, and find/scope vanished.
        for args in [
            json!({"mode":"content","extract":"auto","format":"json"}),
            json!({"mode":"outline","extract":"links","format":"json"}),
            json!({"mode":"model","extract":"auto"}),
            json!({"logs":"console","extract":"auto","format":"json"}),
            json!({"find":"Price","extract":"auto"}),
            json!({"scope":"e5","extract":"links"}),
        ] {
            assert!(see(&args).is_err(), "{args}");
        }
        let err = act(&json!({"action":"extract","find":"Price"}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("find"), "{err}");
        for ok in [
            json!({"extract":"auto","format":"json"}),
            json!({"mode":"extract","extract":"auto"}),
            json!({"mode":"content","scope":"e5"}),
            json!({"logs":"network"}),
            json!({"find":"Price"}),
        ] {
            assert!(see(&ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn explicit_empty_text_and_coordinate_floats_remain_supported() {
        assert!(act(&json!({"action":"type","ref":"e1","text":""})).is_ok());
        assert!(act(&json!({"action":"click","x":1.5,"y":2})).is_ok());
        assert!(act(&json!({"action":"fill","fields":[{"label":"Agree","check":false}]})).is_ok());
        assert!(act(&json!({"action":"fill","fields":[{"label":"Email","role":"textbox","nth":2,"text":"a@b.test"}],"submit":"selector=button[type=submit]"})).is_ok());
        assert!(act(
            &json!({"action":"fill","fields":[{"label":"Email","nth":0,"text":"a@b.test"}]})
        )
        .is_err());
        assert!(see(&json!({"mode":"content","budget":10})).is_ok());
        assert!(see(&json!({"mode":"extract","extract":"auto"})).is_ok());
        assert!(see(&json!({"mode":"extract"})).is_err());
        for args in [
            json!({"mode":"typo"}),
            json!({"mode":true}),
            json!({"budget":-1}),
            json!({"extract":"typo"}),
        ] {
            assert!(see(&args).is_err(), "{args}");
        }
    }

    #[test]
    fn act_rejects_see_only_filter_and_scope_instead_of_ignoring_them() {
        for args in [
            json!({"action":"navigate","url":"https://example.com","filter":"button"}),
            json!({"action":"navigate","url":"https://example.com","scope":"main"}),
            json!({"action":"click","text":"Next","filter":"link"}),
        ] {
            let err = act(&args).unwrap_err().to_string();
            assert!(
                err.contains("see(url=..."),
                "expected pointer to see: {err}"
            );
        }
        // `see` steps inside `run` still accept filter and scope.
        assert!(run(
            &json!({"steps":[{"action":"see","url":"https://example.com","filter":"button"}]})
        )
        .is_ok());
    }
}
