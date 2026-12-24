//! `run` handler + the step executor (`execute_step`) for batch sequences.
//!
//! Steps are action objects with `if`/`while`/`see`/`state` extensions; the
//! executor resolves addressing exactly like `act`, waits for settle after
//! navigations, and annotates errors with the step path and page state.

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::Value;

use crate::action::Action;
use crate::error::{BladeError, Result};
use crate::page::Page;

use super::act::{handle_act, handle_act_with_eval};
use super::see::handle_see_tool;
use super::state::handle_state_step;

const MAX_SAVED_BYTES: usize = 8 * 1024 * 1024;

pub async fn handle_run(args: &Value, page: &mut Page) -> Result<String> {
    super::validate::run(args)?;
    let json_out = args.get("format").and_then(Value::as_str) == Some("json");
    let slim = args.get("slim").and_then(Value::as_bool).unwrap_or(false);
    let steps = args
        .get("steps")
        .and_then(|s| s.as_array())
        .ok_or_else(|| crate::error::BladeError::Other("run requires 'steps' array".into()))?;

    let mut observations = Vec::new();
    let mut results = Vec::new();
    let mut vars: HashMap<String, String> = HashMap::new();
    let mut ok_count = 0usize;
    let total = steps.len();
    // Track page moves: a navigation mid-run can consume a later step's
    // target (an auto-applying filter click, an SPA route change). The
    // failing step's error names the navigation so the agent can tell
    // "obsolete step" from "wrong step" — and `optional:true` continues
    // past steps whose goal is already met.
    let mut prev_url = page.model().url().to_string();
    let mut last_nav: Option<(usize, String)> = None;
    for (i, step) in steps.iter().enumerate() {
        // JSON receipts already own the output of earlier steps.
        if json_out {
            observations.clear();
        }
        let step_num = i + 1; // 1-based for human-readable error messages
        let optional = step
            .get("optional")
            .and_then(|o| o.as_bool())
            .unwrap_or(false);
        let before = observations.len();
        match execute_step(
            page,
            step,
            &step_num.to_string(),
            &mut observations,
            &mut vars,
            slim,
        )
        .await
        {
            Ok(()) => {
                if json_out {
                    results.push(serde_json::json!({"step":step_num,"status":"ok","output":observations[before..].join("\n")}));
                }
                ok_count += 1;
                let curr_url = page.model().url().to_string();
                if curr_url != prev_url {
                    last_nav = Some((step_num, curr_url.clone()));
                }
                prev_url = curr_url;
            }
            // Closed and dead-tab errors propagate unwrapped so serve() self-heals.
            Err(BladeError::Closed) => return Err(BladeError::Closed),
            Err(e) if super::is_dead_tab_error(&e) => return Err(e),
            Err(e) => {
                if optional {
                    if json_out {
                        results.push(serde_json::json!({"step":step_num,"status":"optional_failed","output":observations[before..].join("\n"),"error":e.to_string()}));
                    }
                    observations.push(format!(
                        "step {step_num} (optional): failed — {e} (continued)"
                    ));
                    prev_url = page.model().url().to_string();
                    continue;
                }
                let nav_ctx = match &last_nav {
                    Some((n, url)) if *n < step_num => format!(
                        "\nnote: step {n} navigated the page ({url}) — if the run's goal is already met, this failing step may be obsolete; mark it optional:true to continue past such failures."
                    ),
                    _ => String::new(),
                };
                if json_out {
                    results.push(serde_json::json!({"step":step_num,"status":"failed","output":observations[before..].join("\n"),"error":e.to_string()}));
                    return super::bounded_json(&serde_json::json!({
                        "status":"stopped","stopped_at":step_num,"results":results,
                        "error":e.to_string(),"page":page.view(1200),
                        "note":format!("completed effects remain applied; verify the failed step's outcome before retrying.{nav_ctx}")
                    }));
                }
                // W5: a page-step failure is a structured result, not an
                // exception — the run stops at the step and the result still
                // carries every prior observation, so a surrounding pipeline
                // keeps the context an exception would have thrown away.
                // (Closed stays unwrapped above so serve() can self-heal.)
                let mut out = format!(
                    "run stopped at step {step_num} of {total} ({ok_count} ok): {e}{nav_ctx}"
                );
                if !observations.is_empty() {
                    out.push_str("\n--- steps before the stop ---\n");
                    out.push_str(&observations.join("\n"));
                }
                if !out.contains("--- current page state ---") {
                    out.push_str(&format!(
                        "\n--- current page state ---\n{}",
                        page.view(1200)
                    ));
                }
                out.push_str("\nnote: completed effects remain applied; verify the failed step's outcome before retrying.");
                return Ok(out);
            }
        }
    }
    if json_out {
        super::bounded_json(&serde_json::json!({"status":"completed","results":results}))
    } else {
        Ok(observations.join("\n"))
    }
}

fn children<'a>(step: &'a Value, key: &str) -> &'a [Value] {
    step.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Unified wait/condition field resolution (G02): ONE expression contract for
/// `act`, nested `batch`, `run` steps and `if`/`while`.
///
/// - `condition:"js"` takes the expression from `js=` (preferred) or `text=`
///   (the documented legacy alias - the CLI and older prompts put the
///   expression there). Both set to DIFFERENT values is ambiguous and is
///   rejected; neither set is rejected before an empty expression could be
///   waited on (the old behavior silently timed out on it).
/// - A non-js condition with a `js=` field is rejected: that field would be
///   silently ignored, which is exactly the confusion this contract kills.
/// - No condition + `text=` keeps the long-documented "wait for this text";
///   no condition + `js=` alone means a js condition; neither → the caller's
///   default (settle for wait/if).
pub(super) fn resolve_condition_fields(
    cond: &str,
    text: &str,
    js: &str,
    default_cond: &str,
) -> Result<(String, String)> {
    let cond = cond.trim();
    if cond.is_empty() {
        return match (text.is_empty(), js.is_empty()) {
            (false, false) => Err(crate::error::BladeError::Usage(
                "wait: both 'text' and 'js' are set but condition= is empty - pass condition=\"js\" (js expression) or condition=\"text\" (page text), or drop one field".into(),
            )),
            (false, true) => Ok(("text".to_string(), text.to_string())),
            (true, false) => Ok(("js".to_string(), js.to_string())),
            (true, true) => Ok((default_cond.to_string(), String::new())),
        };
    }
    if cond == "js" {
        return match (js.is_empty(), text.is_empty()) {
            (false, true) => Ok(("js".to_string(), js.to_string())),
            (true, false) => Ok(("js".to_string(), text.to_string())),
            (false, false) => {
                if js == text {
                    Ok(("js".to_string(), js.to_string()))
                } else {
                    Err(crate::error::BladeError::Usage(
                        "wait condition=js: 'js' and 'text' both carry an expression and they differ - pass the expression once (js= preferred; text= is the legacy alias)".into(),
                    ))
                }
            }
            (true, true) => Err(crate::error::BladeError::Usage(
                "wait condition=js needs the expression in 'js' (or the legacy 'text' alias) - got neither".into(),
            )),
        };
    }
    if !matches!(
        cond,
        "element"
            | "element-gone"
            | "selector"
            | "selector-gone"
            | "title"
            | "url"
            | "url-change"
            | "text"
            | "text-gone"
            | "settle"
            | "network"
            | "network-idle"
    ) {
        return Err(BladeError::Usage(format!(
            "unknown wait condition '{cond}' - use element, element-gone, selector, selector-gone, text, text-gone, title, url, url-change, js, settle or network"
        )));
    }
    if !js.is_empty() {
        return Err(crate::error::BladeError::Usage(format!(
            "wait: a 'js' field is set but condition=\"{cond}\" does not evaluate JavaScript - use condition=\"js\", or drop the js field"
        )));
    }
    if matches!(
        cond,
        "element"
            | "element-gone"
            | "selector"
            | "selector-gone"
            | "title"
            | "url"
            | "text"
            | "text-gone"
    ) && text.is_empty()
    {
        return Err(crate::error::BladeError::Usage(format!(
            "wait condition=\"{cond}\" needs a non-empty match value in 'text'"
        )));
    }
    Ok((cond.to_string(), text.to_string()))
}

pub(super) fn condition_from_args(args: &Value, default: &str) -> Result<(String, String)> {
    let cond = args.get("condition").and_then(Value::as_str).unwrap_or("");
    let text = args.get("text").and_then(Value::as_str).unwrap_or("");
    let js = args.get("js").and_then(Value::as_str).unwrap_or("");
    if let Some(selector) = args
        .get("selector")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if !matches!(cond, "" | "selector" | "selector-gone") || !text.is_empty() || !js.is_empty()
        {
            return Err(BladeError::Usage(
                "selector wait cannot be combined with another condition/text/js".into(),
            ));
        }
        let resolved = if cond == "selector-gone" {
            "selector-gone"
        } else {
            "selector"
        };
        return Ok((resolved.into(), selector.into()));
    }
    resolve_condition_fields(cond, text, js, default)
}

/// `while` condition: like [`condition_from_args`] with an `element` default,
/// but that default needs a needle. An empty element match is true on any
/// page with one visible element, so the body would run `max` times with no
/// exit test (wait/if default to settle instead, which is finite).
pub(super) fn while_condition(step: &Value) -> Result<(String, String)> {
    let (condition, needle) = condition_from_args(step, "element")?;
    if condition == "element" && needle.is_empty() {
        return Err(BladeError::Usage(
            "while needs an exit test: text= (loops while that element is visible), selector=, or condition=js with js= - without one it matches every page and runs max times".into(),
        ));
    }
    Ok((condition, needle))
}

/// Timeout validation shared by wait/if/while (G02): integer seconds,
/// 0-3600. A fractional/string/negative value is a loud usage error instead
/// of a silent fallback to the default, and the cap stops a mistyped
/// "60000" from pinning the server for most of a day.
pub(super) fn resolve_wait_timeout(step: &Value, default_secs: u64) -> Result<std::time::Duration> {
    let Some(t) = step.get("timeout") else {
        return Ok(std::time::Duration::from_secs(default_secs));
    };
    let secs = t.as_u64().ok_or_else(|| {
        crate::error::BladeError::Usage(
            "timeout must be an integer number of seconds (0-3600)".into(),
        )
    })?;
    if secs > 3600 {
        return Err(crate::error::BladeError::Usage(format!(
            "timeout {secs}s exceeds the 3600s cap - use shorter, iterative waits instead"
        )));
    }
    Ok(std::time::Duration::from_secs(secs))
}

// Exact variable names keep priority. Only the explicit #/ syntax asks
// for a JSON pointer. Resolve against this step's current values, so loops
// see rebindings and repeated pointers parse a large result just once.
#[derive(Default)]
struct Pointers(HashMap<String, Value>);

impl Pointers {
    fn resolve<'a>(
        &'a mut self,
        key: &str,
        vars: &'a HashMap<String, String>,
    ) -> Result<Option<Cow<'a, str>>> {
        if let Some(value) = vars.get(key) {
            return Ok(Some(Cow::Borrowed(value)));
        }
        let Some((name, path)) = key.split_once("#/") else {
            return Ok(None);
        };
        let raw = vars.get(name).ok_or_else(|| {
            BladeError::Usage(format!("no saved result named '{name}' for JSON lookup"))
        })?;
        let root = match self.0.entry(name.to_owned()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(serde_json::from_str(raw).map_err(|_| {
                    BladeError::Usage(format!(
                        "'{name}' is not JSON; save the read with format=json"
                    ))
                })?)
            }
        };
        let Some(value) = root.pointer(&format!("/{path}")) else {
            let hint = if root.get("artifact").is_some() {
                "read the artifact first"
            } else {
                "check the saved result and array index"
            };
            return Err(BladeError::Usage(format!(
                "missing JSON path '{key}'; {hint}"
            )));
        };
        Ok(Some(match value {
            Value::String(s) => Cow::Borrowed(s),
            Value::Number(_) | Value::Bool(_) => Cow::Owned(value.to_string()),
            _ => {
                return Err(BladeError::Usage(format!(
                    "'{key}' must select a string, number or boolean"
                )))
            }
        }))
    }
}

/// Substitute `{{var}}` placeholders in a step's own string fields in a single
/// pass (deterministic and immune to second-order expansion when a saved value
/// itself contains `{{other}}`). Branches and loops execute directly from
/// the original plan so we never copy or eagerly interpolate their bodies.
/// Batch children run in act instead and need the current substitutions.
fn substitute_vars<'a>(value: &'a Value, vars: &HashMap<String, String>) -> Result<Cow<'a, Value>> {
    fn needs_expansion(v: &Value, top: bool) -> bool {
        match v {
            Value::String(s) => s.contains("{{"),
            Value::Array(arr) => arr.iter().any(|v| needs_expansion(v, false)),
            Value::Object(map) => map.iter().any(|(k, val)| {
                if top
                    && (matches!(k.as_str(), "then" | "else" | "save_as")
                        || (k == "steps" && v["action"] != "batch"))
                {
                    return false;
                }
                needs_expansion(val, false)
            }),
            _ => false,
        }
    }
    if !needs_expansion(value, true) {
        return Ok(Cow::Borrowed(value));
    }
    fn replace_str(
        s: &str,
        vars: &HashMap<String, String>,
        left: &mut usize,
        pointers: &mut Pointers,
    ) -> Result<String> {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(close) = rest.find("}}") {
            if let Some(open) = rest[..close].rfind("{{") {
                if let Some(val) = pointers.resolve(&rest[open + 2..close], vars)? {
                    *left = left.checked_sub(val.len()).ok_or_else(|| BladeError::Usage(
                        "saved values exceed 8 MiB of substitutions in one step; use smaller reads".into()
                    ))?;
                    out.push_str(&rest[..open]);
                    out.push_str(&val);
                    rest = &rest[close + 2..];
                    continue;
                }
            }
            out.push_str(&rest[..close + 2]);
            rest = &rest[close + 2..];
        }
        out.push_str(rest);
        Ok(out)
    }
    fn walk(
        v: &Value,
        vars: &HashMap<String, String>,
        top: bool,
        left: &mut usize,
        pointers: &mut Pointers,
    ) -> Result<Value> {
        Ok(match v {
            Value::String(s) => Value::String(replace_str(s, vars, left, pointers)?),
            Value::Array(arr) => Value::Array(
                arr.iter()
                    .map(|x| walk(x, vars, false, left, pointers))
                    .collect::<Result<_>>()?,
            ),
            Value::Object(map) => {
                let mut out = serde_json::Map::with_capacity(map.len());
                for (k, val) in map {
                    if top
                        && (matches!(k.as_str(), "then" | "else")
                            || (k == "steps" && v["action"] != "batch"))
                    {
                        continue;
                    }
                    if top && k == "save_as" {
                        out.insert(k.clone(), val.clone());
                    } else {
                        out.insert(k.clone(), walk(val, vars, false, left, pointers)?);
                    }
                }
                Value::Object(out)
            }
            other => other.clone(),
        })
    }
    // Bound repeated references to a large read before allocating the
    // expanded string. Use the same size as one MCP input frame.
    let mut left = MAX_SAVED_BYTES;
    walk(value, vars, true, &mut left, &mut Pointers::default()).map(Cow::Owned)
}

/// Rebinding a loop variable replaces its previous allocation. Keep the
/// completed step's receipt even if its value cannot fit in the plan.
fn save(vars: &mut HashMap<String, String>, name: &str, value: String) -> Result<()> {
    let used: usize = vars
        .iter()
        .filter(|(k, _)| k.as_str() != name)
        .map(|(_, v)| v.len())
        .sum();
    if used + value.len() > MAX_SAVED_BYTES {
        return Err(BladeError::Other(
            "step completed but save_as would exceed 8 MiB of saved values; use a smaller read or page the artifact".into()
        ));
    }
    vars.insert(name.to_string(), value);
    Ok(())
}

// Optional failures are scoped to their own step, including branch/loop bodies.
async fn execute_nested_step(
    page: &mut Page,
    step: &Value,
    path: &str,
    observations: &mut Vec<String>,
    vars: &mut HashMap<String, String>,
    slim: bool,
) -> Result<()> {
    match Box::pin(execute_step(page, step, path, observations, vars, slim)).await {
        Err(BladeError::Closed) => Err(BladeError::Closed),
        Err(e) if super::is_dead_tab_error(&e) => Err(e),
        Err(e) if step.get("optional").and_then(Value::as_bool) == Some(true) => {
            observations.push(format!("step {path} (optional): failed — {e} (continued)"));
            Ok(())
        }
        result => result,
    }
}

// Conditions navigate only once, after validating the interpolated test.
async fn open_condition_url(page: &mut Page, step: &Value) -> Result<()> {
    if let Some(url) = step
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if crate::realbrowser::input_paused() {
            return Err(crate::realbrowser::paused_error());
        }
        if let Some(block) = step
            .get("block")
            .and_then(Value::as_str)
            .filter(|b| !b.is_empty())
        {
            let mask = page.set_block_classes(block).await?;
            page.remember_block_choice(url, block, mask != 0);
        }
        page.navigate(url).await?;
    }
    Ok(())
}

/// Execute a branch/read/state step or delegate to the shared act dispatcher.
/// Recursion supports nested conditions without duplicating input mechanics.
///
/// Paths keep the wire format: top-level steps start at 1, children at 0.
async fn execute_step(
    page: &mut Page,
    raw_step: &Value,
    path: &str,
    observations: &mut Vec<String>,
    vars: &mut HashMap<String, String>,
    inherited_slim: bool,
) -> Result<()> {
    let before = observations.len();
    let mut substituted = substitute_vars(raw_step, vars)?;
    let action_str = raw_step.get("action").and_then(Value::as_str).unwrap_or("");
    let control = matches!(action_str, "if" | "while" | "wait");
    let slim = raw_step
        .get("slim")
        .and_then(Value::as_bool)
        .unwrap_or(inherited_slim);
    if slim && !control && raw_step.get("slim").is_none() {
        substituted.to_mut()["slim"] = Value::Bool(true);
    }
    let step = substituted.as_ref();
    // The plan already passed static validation. Action, read and state
    // handlers revalidate their own arguments after interpolation.
    if control && !vars.is_empty() {
        super::validate::fields(step, "run step")?;
    }
    let save_as = step
        .get("save_as")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());

    match action_str {
        "if" => {
            let timeout = resolve_wait_timeout(step, 5)?;
            let (condition, match_text) = condition_from_args(step, "settle")?;
            open_condition_url(page, step).await?;

            // Evaluate the condition (waits up to timeout). A deterministic
            // evaluation failure (a js syntax error) fails the STEP with the
            // reason instead of silently taking the else branch.
            let met = match crate::action::eval_condition(
                page.cdp_ref(),
                &condition,
                &match_text,
                timeout,
                Some(page.in_flight_ref()),
            )
            .await?
            {
                crate::action::CondOutcome::Met => true,
                crate::action::CondOutcome::Timeout => false,
                crate::action::CondOutcome::Error(e) => {
                    return Err(crate::error::BladeError::Other(format!(
                        "step {path} if: {e}"
                    )));
                }
            };

            let label = if met { "then" } else { "else" };
            let branch = children(raw_step, label);

            if branch.is_empty() {
                if met {
                    observations.push(format!(
                        "step {path}: if({condition} \"{match_text}\") → then (no steps)"
                    ));
                } else {
                    observations.push(format!(
                        "step {path}: if({condition} \"{match_text}\") → skipped (condition not met; budget {}s)",
                        timeout.as_secs()
                    ));
                }
            } else {
                observations.push(format!(
                    "step {path}: if({condition} \"{match_text}\") → {label}"
                ));
                page.capture_condition(&condition, met).await?;
                for (j, sub_step) in branch.iter().enumerate() {
                    let sub_path = format!("{path}.{j}");
                    Box::pin(execute_nested_step(
                        page,
                        sub_step,
                        &sub_path,
                        observations,
                        vars,
                        slim,
                    ))
                    .await?;
                }
            }
        }
        "while" => {
            let timeout = resolve_wait_timeout(step, 5)?;
            let (mut condition, mut match_text) = while_condition(step)?;
            let max = step.get("max").and_then(|m| m.as_u64()).unwrap_or(10) as usize;
            let body = children(raw_step, "steps");
            open_condition_url(page, step).await?;
            for i in 0..max {
                if i > 0 && !vars.is_empty() {
                    // The body can save a new value used by the exit test.
                    (condition, match_text) =
                        while_condition(substitute_vars(raw_step, vars)?.as_ref())?;
                }
                let met = match crate::action::eval_condition(
                    page.cdp_ref(),
                    &condition,
                    &match_text,
                    timeout,
                    Some(page.in_flight_ref()),
                )
                .await?
                {
                    crate::action::CondOutcome::Met => true,
                    crate::action::CondOutcome::Timeout => false,
                    crate::action::CondOutcome::Error(e) => {
                        return Err(crate::error::BladeError::Other(format!(
                            "step {path} while: {e}"
                        )));
                    }
                };
                if !met {
                    observations.push(format!("step {path}: while({condition} \"{match_text}\") \u{2192} done after {i} iterations"));
                    break;
                }
                observations.push(format!(
                    "step {path}: while({condition} \"{match_text}\") iteration {i}"
                ));
                let _ = page.recapture().await?;
                for (j, sub_step) in body.iter().enumerate() {
                    let sub_path = format!("{path}.{i}.{j}");
                    Box::pin(execute_nested_step(
                        page,
                        sub_step,
                        &sub_path,
                        observations,
                        vars,
                        slim,
                    ))
                    .await?;
                }
                if i + 1 == max {
                    observations.push(format!(
                        "step {path}: while \u{2192} reached max ({max}) iterations"
                    ));
                }
            }
        }
        "js" | "eval" => {
            // JS eval uses the same bounded payload/artifact contract as act eval.
            let js_code = step
                .get("js")
                .and_then(|j| j.as_str())
                .or_else(|| step.get("text").and_then(|t| t.as_str()))
                .unwrap_or("");
            if js_code.is_empty() {
                return Err(crate::error::BladeError::Other(
                    "js step requires 'js' field".into(),
                ));
            }
            let mut eval_args = Cow::Borrowed(step);
            if action_str == "js" {
                eval_args.to_mut()["action"] = serde_json::json!("eval");
                eval_args.to_mut()["js"] = serde_json::json!(js_code);
            }
            let mut saved = String::new();
            let capture = save_as.map(|_| &mut saved);
            match Box::pin(handle_act_with_eval(&eval_args, page, capture)).await {
                Ok(result) => {
                    // handle_eval already offloads large data. A second cap
                    // destroys usable JSON and forces a repeat tool call.
                    observations.push(format!("step {path}: js → {result}"));
                    if let Some(var) = save_as {
                        save(vars, var, saved)?;
                    }
                }
                // Closed and dead-tab errors propagate unwrapped so serve() self-heals.
                Err(BladeError::Closed) => return Err(BladeError::Closed),
                Err(e) if super::is_dead_tab_error(&e) => return Err(e),
                Err(e) => {
                    let _ = page.recapture().await;
                    let view = page.view(2000);
                    return Err(crate::error::BladeError::Other(format!(
                        "step {path} js failed: {e}\n\n--- current page state ---\n{view}"
                    )));
                }
            }
        }
        "see" | "extract" => {
            // v3.10: read steps — `run` can navigate, interact, and extract in
            // ONE call; with while-loops this turns multi-page scraping into a
            // single tool call. W1: `extract` is accepted as an alias (the
            // docs promise every act action works in run steps; agents wrote
            // {"action":"extract"} and got "unknown action" — silently, under
            // optional:true).
            let mut see_args = step.clone();
            if action_str == "extract" && see_args.get("extract").is_none() {
                if let Some(obj) = see_args.as_object_mut() {
                    obj.insert("extract".into(), serde_json::json!("auto"));
                }
            }
            if see_args.get("budget").is_none() {
                if let Some(obj) = see_args.as_object_mut() {
                    obj.insert("budget".into(), serde_json::json!(3000));
                }
            }
            // url= and block= navigate first via handle_see_tool (no duplicate
            // settle wait after page.navigate).
            let out = handle_see_tool(&see_args, page).await?;
            let chars = out.chars().count();
            observations.push(format!("step {path}: {action_str} ({chars} chars):\n{out}"));
            if let Some(var) = save_as {
                save(vars, var, out.trim().to_string())?;
            }
        }
        "state" | "open-tab" | "close-tab" | "switch-tab" | "save" | "load" | "cookies"
        | "set-cookie" => {
            let mut state_args = step.clone();
            if action_str != "state" {
                if let Some(obj) = state_args.as_object_mut() {
                    if !obj.contains_key("op") {
                        obj.insert(
                            "op".to_string(),
                            serde_json::Value::String(action_str.to_string()),
                        );
                    }
                }
            }
            match handle_state_step(&state_args, page).await {
                Ok((result, tab_id)) => {
                    if result.len() > 12000 {
                        let artifact = crate::artifacts::write_artifact(&result, "txt")?;
                        observations
                            .push(format!("step {path}: {}", super::artifact_hint(&artifact)));
                    } else {
                        observations.push(format!("step {path}: {result}"));
                    }
                    if let Some(var) = save_as {
                        save(
                            vars,
                            var,
                            tab_id.unwrap_or_else(|| result.trim().to_string()),
                        )?;
                    }
                }
                Err(BladeError::Closed) => return Err(BladeError::Closed),
                Err(e) if super::is_dead_tab_error(&e) => return Err(e),
                Err(e) => {
                    let _ = page.recapture().await;
                    let view = page.view(3000);
                    return Err(crate::error::BladeError::Other(format!(
                        "step {path} state failed: {e}\n\n--- current page state ---\n{view}"
                    )));
                }
            }
        }
        "wait" => {
            let timeout = resolve_wait_timeout(step, 10)?;
            let (condition, match_text) = condition_from_args(step, "settle")?;
            let else_steps = children(raw_step, "else");

            open_condition_url(page, step).await?;
            if else_steps.is_empty() {
                // Gate semantics (unchanged): a timeout is a real error that
                // carries the page state, so the agent can recover.
                let action = Action::Wait {
                    condition,
                    text: match_text,
                    timeout,
                };
                match page.act(action).await {
                    Ok((delta, verdict)) => {
                        observations.push(format!(
                            "step {path}: {verdict}\n{}",
                            if slim {
                                String::new()
                            } else {
                                page.delta_view(&delta, 4000)
                            }
                        ));
                    }
                    Err(BladeError::Closed) => return Err(BladeError::Closed),
                    Err(e) if super::is_dead_tab_error(&e) => return Err(e),
                    Err(e) => {
                        let _ = page.recapture().await;
                        let view = page.view(3000);
                        return Err(crate::error::BladeError::Other(format!(
                            "step {path} wait failed: {e}\n\n--- current page state ---\n{view}"
                        )));
                    }
                }
            } else {
                // wait + else: a gate with a fallback branch — the branch runs
                // only when the condition times out, and the outcome line says
                // which path was taken. Honor the caller's full timeout (only
                // pass in_flight for network/network-idle; confirmed-absence
                // fast-exit belongs to `if`/`while`, not `wait`).
                let probe = if matches!(condition.as_str(), "network" | "network-idle") {
                    Some(page.in_flight_ref())
                } else {
                    None
                };
                let met = match crate::action::eval_condition(
                    page.cdp_ref(),
                    &condition,
                    &match_text,
                    timeout,
                    probe,
                )
                .await?
                {
                    crate::action::CondOutcome::Met => true,
                    crate::action::CondOutcome::Timeout => false,
                    crate::action::CondOutcome::Error(e) => {
                        return Err(crate::error::BladeError::Other(format!(
                            "step {path} wait: {e}"
                        )));
                    }
                };
                if met {
                    observations.push(format!(
                        "step {path}: wait({condition} \"{match_text}\") → matched"
                    ));
                    page.capture_condition(&condition, true).await?;
                } else {
                    observations.push(format!(
                        "step {path}: wait({condition} \"{match_text}\") → timeout {}s → else",
                        timeout.as_secs()
                    ));
                    page.capture_condition(&condition, false).await?;
                    for (j, sub_step) in else_steps.iter().enumerate() {
                        let sub_path = format!("{path}.{j}");
                        Box::pin(execute_nested_step(
                            page,
                            sub_step,
                            &sub_path,
                            observations,
                            vars,
                            slim,
                        ))
                        .await?;
                    }
                }
            }
        }
        _ => {
            // Share the act dispatcher: coordinates, type+press, dialogs,
            // addressing and future fixes must have one implementation.
            match Box::pin(handle_act(step, page)).await {
                Ok(result)
                    if action_str == "batch" && result.starts_with("batch stopped at step ") =>
                {
                    return Err(BladeError::Other(result));
                }
                Ok(result) => {
                    observations.push(format!("step {path}: {result}"));
                    if let Some(var) = save_as {
                        save(vars, var, result.trim().to_string())?;
                    }
                }
                Err(BladeError::Closed) => return Err(BladeError::Closed),
                Err(e) if super::is_dead_tab_error(&e) => return Err(e),
                Err(e) => return Err(BladeError::Other(format!("step {path} failed: {e}"))),
            }
        }
    }
    if control {
        if let Some(var) = save_as {
            save(
                vars,
                var,
                observations[before..].join("\n").trim_end().to_string(),
            )?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod condition_contract_tests {
    //! G02: the unified wait-expression contract. These lock the acceptance
    //! matrix for `resolve_condition_fields` / `resolve_wait_timeout` — the
    //! footer of every `act wait`, batch step, `run` step and if/while.

    use super::{resolve_condition_fields, resolve_wait_timeout};
    use serde_json::json;

    #[test]
    fn js_condition_accepts_js_field_and_legacy_text_alias() {
        // The G02 defect: condition=js with the expression in `js` used to be
        // ignored (waited on text=""), timing out. The js field is now the
        // primary carrier; `text` remains the documented legacy alias.
        let (c, e) = resolve_condition_fields("js", "", "true", "settle").unwrap();
        assert_eq!((c.as_str(), e.as_str()), ("js", "true"));
        let (c, e) = resolve_condition_fields("js", "true", "", "settle").unwrap();
        assert_eq!((c.as_str(), e.as_str()), ("js", "true"));
        // Both, identical: unambiguous, accepted.
        let (c, e) = resolve_condition_fields("js", "true", "true", "settle").unwrap();
        assert_eq!((c.as_str(), e.as_str()), ("js", "true"));
    }

    #[test]
    fn conflicting_or_missing_expressions_fail_fast() {
        // Both fields with different content: which one is the expression?
        let err = resolve_condition_fields("js", "a", "b", "settle").unwrap_err();
        assert!(err.to_string().contains("differ"), "{err}");
        // Neither: reject before an empty expression can be waited on.
        let err = resolve_condition_fields("js", "", "", "settle").unwrap_err();
        assert!(err.to_string().contains("got neither"), "{err}");
        // A js field with a non-js condition would be silently ignored: reject.
        let err = resolve_condition_fields("text", "hello", "1+1", "settle").unwrap_err();
        assert!(
            err.to_string().contains("does not evaluate JavaScript"),
            "{err}"
        );
        // No condition + both fields: ambiguous.
        let err = resolve_condition_fields("", "x", "y", "settle").unwrap_err();
        assert!(err.to_string().contains("condition="), "{err}");
    }

    #[test]
    fn legacy_text_wait_and_defaults_survive() {
        // text= without condition keeps the documented "wait for this text".
        let (c, e) = resolve_condition_fields("", "Sign in", "", "settle").unwrap();
        assert_eq!((c.as_str(), e.as_str()), ("text", "Sign in"));
        // js= without condition means a js condition.
        let (c, e) = resolve_condition_fields("", "", "window.ready", "settle").unwrap();
        assert_eq!((c.as_str(), e.as_str()), ("js", "window.ready"));
        // Neither: the caller's default (settle for wait/if, element for while).
        let (c, _) = resolve_condition_fields("", "", "", "settle").unwrap();
        assert_eq!(c, "settle");
        let (c, _) = resolve_condition_fields("", "", "", "element").unwrap();
        assert_eq!(c, "element");
        // Explicit text condition with a needle passes through.
        let (c, e) = resolve_condition_fields("text", "hello", "", "settle").unwrap();
        assert_eq!((c.as_str(), e.as_str()), ("text", "hello"));
        // Empty needle for a content condition is a loud error, not an
        // instant "met" ('' is a substring of everything).
        let err = resolve_condition_fields("text", "", "", "settle").unwrap_err();
        assert!(err.to_string().contains("non-empty match value"), "{err}");
    }

    #[test]
    fn timeout_contract_is_integer_seconds_zero_to_hour() {
        use std::time::Duration;
        let t = |v: serde_json::Value| resolve_wait_timeout(&json!({"timeout": v}), 10);
        assert_eq!(t(json!(0)).unwrap(), Duration::from_secs(0));
        assert_eq!(t(json!(45)).unwrap(), Duration::from_secs(45));
        assert_eq!(t(json!(3600)).unwrap(), Duration::from_secs(3600));
        // Missing → the caller's default.
        assert_eq!(
            resolve_wait_timeout(&json!({}), 10).unwrap(),
            Duration::from_secs(10)
        );
        // Fractional / string / negative / oversized: all loud.
        for bad in [
            json!(1.5),
            json!("10"),
            json!(-3),
            json!(3601),
            json!(u64::MAX),
        ] {
            assert!(t(bad.clone()).is_err(), "timeout {bad} should be rejected");
        }
    }

    #[test]
    fn pointers_extract_scalars_once_and_refuse_missing_values_before_input() {
        use std::collections::HashMap;
        let mut vars = HashMap::from([
            (
                "r".to_owned(),
                r#"{"a/b":[{"~x":"{{secret}}","n":0,"ok":false,"empty":"","none":null}]}"#
                    .to_owned(),
            ),
            ("secret".to_owned(), "do not substitute".to_owned()),
        ]);
        let step = json!({"text":"{{r#/a~1b/0/~0x}}:{{r#/a~1b/0/n}}:{{r#/a~1b/0/ok}}:{{r#/a~1b/0/empty}}"});
        assert_eq!(
            super::substitute_vars(&step, &vars).unwrap()["text"],
            "{{secret}}:0:false:"
        );
        for bad in [
            "{{r#/a~1b/0/none}}",
            "{{r#/a~1b}}",
            "{{r#/a~1b/1}}",
            "{{secret#/x}}",
            "{{unset#/x}}",
        ] {
            assert!(
                super::substitute_vars(&json!({"text":bad}), &vars).is_err(),
                "{bad}"
            );
        }
        vars.insert("r#/old".into(), "literal".into());
        assert_eq!(
            super::substitute_vars(&json!("{{r#/old}}"), &vars)
                .unwrap()
                .as_ref(),
            "literal"
        );
    }

    #[test]
    fn save_as_interpolation_round_trip() {
        use std::collections::HashMap;
        let mut vars = HashMap::new();
        super::save(&mut vars, "token", "abc-123".into()).unwrap();
        super::save(&mut vars, "count", "42".into()).unwrap();
        let step = json!({
            "action": "type",
            "ref": "e1",
            "url": "https://example.com/{{token}}",
            "text": "tok={{token}}&n={{count}}&missing={{unknown}}",
            "then": [{"action": "navigate", "url": "https://example.com/{{token}}"}]
        });
        let resolved = super::substitute_vars(&step, &vars).unwrap();
        assert_eq!(resolved["text"], "tok=abc-123&n=42&missing={{unknown}}");
        assert_eq!(resolved["url"], "https://example.com/abc-123");
        // Nested branch steps keep placeholders until that branch executes so
        // earlier steps inside the branch can bind/override vars.
        assert!(resolved.get("then").is_none());
        vars.insert("token".into(), "next".into());
        let child = super::substitute_vars(&super::children(&step, "then")[0], &vars).unwrap();
        assert_eq!(child["url"], "https://example.com/next");

        // Single-pass guarantee: a saved value containing `{{other}}` must
        // never trigger second-order interpolation of another variable.
        let mut tricky = HashMap::new();
        tricky.insert(
            "page_text".to_string(),
            "literal {{secret}} here".to_string(),
        );
        tricky.insert("secret".to_string(), "TOP_SECRET".to_string());
        let step2 = json!({"action": "type", "text": "{{page_text}} / {{secret}}"});
        let resolved2 = super::substitute_vars(&step2, &tricky).unwrap();
        assert_eq!(resolved2["text"], "literal {{secret}} here / TOP_SECRET");
    }

    #[test]
    fn batch_expands_once_and_even_nested_fields_share_the_size_limit() {
        let mut vars = std::collections::HashMap::new();
        vars.insert("text".into(), "literal {{other}}".into());
        vars.insert("other".into(), "wrong".into());
        let step = json!({"action":"batch","steps":[
            {"action":"fill","fields":[{"label":"Name","text":"{{text}}"}]},
            {"action":"eval","js":"{{text}}"}
        ]});
        let out = super::substitute_vars(&step, &vars).unwrap();
        assert_eq!(out["steps"][0]["fields"][0]["text"], "literal {{other}}");
        assert_eq!(out["steps"][1]["js"], "literal {{other}}");
        let large = || "x".repeat(4 * 1024 * 1024 + 1);
        super::save(&mut vars, "text", large()).unwrap();
        super::save(&mut vars, "text", large()).unwrap();
        assert!(super::save(&mut vars, "other", large()).is_err());
        let err = super::substitute_vars(&step, &vars).unwrap_err();
        assert!(err.to_string().contains("8 MiB"));
    }

    #[test]
    fn new_wait_conditions_resolve_cleanly() {
        for cond in ["text-gone", "selector-gone", "element-gone"] {
            let (c, e) = resolve_condition_fields(cond, "Loading...", "", "settle").unwrap();
            assert_eq!((c.as_str(), e.as_str()), (cond, "Loading..."));
            assert!(resolve_condition_fields(cond, "", "", "settle").is_err());
        }
        let (c, e) = resolve_condition_fields("url-change", "", "", "settle").unwrap();
        assert_eq!((c.as_str(), e.as_str()), ("url-change", ""));
    }
}
