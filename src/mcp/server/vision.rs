//! `vision` handler: screenshot (+ optional Set-of-Marks overlay).

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::BladeError;
use crate::page::Page;

static MARK_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Above this many base64 chars a capture is offloaded to a PNG artifact
/// instead of being inlined (see H2 below).
const INLINE_LIMIT: usize = 900_000;

/// One vision capture, before it is shaped for a surface: MCP wraps it as
/// text + image content blocks, the CLI prints `image_path`.
pub struct VisionShot {
    pub text: String,
    /// Base64 image data to inline.
    pub image: Option<String>,
    /// MIME type of the image (`image/png`, `image/jpeg`, `image/webp`).
    pub mime_type: &'static str,
    /// File extension for saving (`png`, `jpg`, `webp`).
    pub ext: &'static str,
    /// Image the handler already wrote to an artifact file (oversized
    /// captures). Returned as a field, not only inside `text`: the CLI used
    /// to see no image and print no `image_path` for exactly these.
    pub image_path: Option<String>,
    pub is_error: bool,
}

impl VisionShot {
    fn error(text: String) -> Self {
        VisionShot {
            text,
            image: None,
            mime_type: "image/png",
            ext: "png",
            image_path: None,
            is_error: true,
        }
    }
}

/// Capture a screenshot of the current page and return it as an MCP image
/// content block (base64 PNG/JPEG/WebP).
///
/// This is the `vision` tool (decision D5) — a rare fallback for canvas
/// content, exotic layouts, or when the structural model fails.
pub async fn handle_vision(
    id: Option<Value>,
    args: &Value,
    page: &mut Page,
) -> std::result::Result<Value, BladeError> {
    let shot = capture_vision(args, page).await?;
    Ok(vision_response(id, shot))
}

/// The MCP JSON-RPC result for a capture: a text block, the image block
/// when inlined, `isError` only on failure.
fn vision_response(id: Option<Value>, shot: VisionShot) -> Value {
    let mut content = vec![json!({ "type": "text", "text": shot.text })];
    if let Some(data) = shot.image {
        content.push(json!({
            "type": "image",
            "data": data,
            "mimeType": shot.mime_type
        }));
    }
    let mut result = json!({ "content": content });
    if shot.is_error {
        result["isError"] = json!(true);
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

/// Screenshot (+ optional Set-of-Marks overlay, full-page, format/quality, or
/// element crop) as a [`VisionShot`]. Shared by the MCP handler and the CLI.
pub async fn capture_vision(
    args: &Value,
    page: &mut Page,
) -> std::result::Result<VisionShot, BladeError> {
    super::validate::vision(args)?;
    let marks = args.get("marks").and_then(|m| m.as_bool()).unwrap_or(false);
    let full_page = args
        .get("full_page")
        .and_then(|m| m.as_bool())
        .unwrap_or(false);
    let (cdp_format, mime_type, ext): (&'static str, &'static str, &'static str) = match args
        .get("format")
        .and_then(|f| f.as_str())
        .unwrap_or("png")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpeg" | "jpg" => ("jpeg", "image/jpeg", "jpg"),
        "webp" => ("webp", "image/webp", "webp"),
        _ => ("png", "image/png", "png"),
    };
    let quality = args
        .get("quality")
        .and_then(|q| q.as_u64())
        .map(|q| q.clamp(1, 100));
    let crop_ref = args.get("ref").and_then(|r| r.as_str()).unwrap_or("");
    let crop_sel = args.get("selector").and_then(|s| s.as_str()).unwrap_or("");
    let mut note = String::new();
    let overlay_id = serde_json::to_string(&format!(
        "blade-marks-{}-{}",
        std::process::id(),
        MARK_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ))?;
    let mut overlay_installed = false;

    // A tab that is not the frontmost one can stall captureScreenshot —
    // Chromium throttles occluded/background renderers, so the call burns
    // its full CDP timeout and vision fails (reproduced live: vision right
    // after open-tab timed out at 30s, twice, on the new tab). Activate
    // only when the target is not already its window's active tab (#89:
    // raising the window on macOS steals focus); best-effort (fails
    // harmlessly when the target is mid-detach).
    let _ = page.activate_if_needed().await;

    // Optional element crop: resolve ref or CSS selector (including open shadow
    // roots and same-origin iframes), scroll into view only if off-screen, and
    // compute CDP clip rect in main-document coordinates.
    let clip: Option<Value> = if !crop_ref.is_empty() || !crop_sel.is_empty() {
        let rect_expr = if !crop_ref.is_empty() {
            page.ensure_ref(crop_ref).await?;
            let (sig, frame) = {
                let el = page
                    .model()
                    .element(crop_ref)
                    .ok_or_else(|| BladeError::StaleRef(crop_ref.to_string()))?;
                (el.raw.sig.clone(), el.raw.frame.clone())
            };
            let sig_js = serde_json::to_string(&sig)?;
            let frame_js = serde_json::to_string(&frame)?;
            format!(
                "((sig,frame)=>{{ {preamble} \
                 let doc=document;const iframes=[]; \
                 for(const idx of frame){{const ifr=deepAll(doc,'iframe')[idx];if(!ifr)return null;iframes.push(ifr);try{{doc=ifr.contentDocument;if(!doc)return null;}}catch(e){{return null;}}}} \
                 const all=deepAll(doc,sel);const fps=frame.join(',');const counts={{}};let el=null; \
                 for(const n of all){{const r=role(n);if(r==='hidden')continue;const nm=name(n,false);const key=r+'\\u0000'+nm;counts[key]=(counts[key]||0)+1;if(fps+'|'+r+'|'+nm+'|'+counts[key]===sig){{el=n;break;}}}} \
                 if(!el)return null; \
                 const b0=el.getBoundingClientRect(); \
                 if(b0.width<=0||b0.height<=0)return null; \
                 const vw=doc.defaultView?doc.defaultView.innerWidth:window.innerWidth; \
                 const vh=doc.defaultView?doc.defaultView.innerHeight:window.innerHeight; \
                 if(b0.top<0||b0.bottom>vh||b0.left<0||b0.right>vw){{try{{el.scrollIntoView({{block:'center',inline:'center',behavior:'instant'}});}}catch(_e){{}}}} \
                 const b=el.getBoundingClientRect(); \
                 if(b.width<=0||b.height<=0)return null; \
                 let ox=0,oy=0; \
                 for(const ifr of iframes){{const ir=ifr.getBoundingClientRect();const cs=getComputedStyle(ifr);ox+=ir.left+ifr.clientLeft+(parseFloat(cs.paddingLeft)||0);oy+=ir.top+ifr.clientTop+(parseFloat(cs.paddingTop)||0);}} \
                 const rx=b.x+ox+window.scrollX,ry=b.y+oy+window.scrollY; \
                 const x=Math.max(0,rx),y=Math.max(0,ry); \
                 const width=b.width-(x-rx),height=b.height-(y-ry); \
                 if(width<=0||height<=0)return null; \
                 return {{x,y,width,height,scale:1}};}})({sig_js},{frame_js})",
                preamble = *crate::page::perception::JS_PREAMBLE,
            )
        } else {
            let sel_js = serde_json::to_string(crop_sel)?;
            format!(
                "((s)=>{{ \
                 try{{document.querySelector(s);}}catch(e){{return {{__blade_err:'invalid CSS selector \"'+s+'\": '+String(e&&e.message||e)}};}} \
                 let found=null; \
                 function scan(root,iframes){{ \
                   const m=root.querySelector(s); \
                   if(m){{const r=m.getBoundingClientRect();if(r.width>0&&r.height>0){{found={{el:m,iframes}};return true;}}}} \
                   const all=root.querySelectorAll('*'); \
                   for(let i=0;i<all.length;i++){{ \
                     const e=all[i]; \
                     if(e.shadowRoot&&scan(e.shadowRoot,iframes))return true; \
                     if(e.tagName==='IFRAME'){{try{{if(e.contentDocument&&scan(e.contentDocument,iframes.concat([e])))return true;}}catch(_e){{}}}} \
                   }} \
                   return false; \
                 }} \
                 if(!scan(document,[]))return null; \
                 const el=found.el,iframes=found.iframes; \
                 const b0=el.getBoundingClientRect(); \
                 if(b0.top<0||b0.bottom>window.innerHeight||b0.left<0||b0.right>window.innerWidth){{try{{el.scrollIntoView({{block:'center',inline:'center',behavior:'instant'}});}}catch(_e){{}}}} \
                 const b=el.getBoundingClientRect(); \
                 if(b.width<=0||b.height<=0)return null; \
                 let ox=0,oy=0; \
                 for(const ifr of iframes){{const ir=ifr.getBoundingClientRect();const cs=getComputedStyle(ifr);ox+=ir.left+ifr.clientLeft+(parseFloat(cs.paddingLeft)||0);oy+=ir.top+ifr.clientTop+(parseFloat(cs.paddingTop)||0);}} \
                 const rx=b.x+ox+window.scrollX,ry=b.y+oy+window.scrollY; \
                 const x=Math.max(0,rx),y=Math.max(0,ry); \
                 const width=b.width-(x-rx),height=b.height-(y-ry); \
                 if(width<=0||height<=0)return null; \
                 return {{x,y,width,height,scale:1}};}})({sel_js})"
            )
        };
        let res = page
            .cdp_ref()
            .eval_isolated_with_timeout(&rect_expr, true, false, std::time::Duration::from_secs(5))
            .await?;
        let val = res.pointer("/result/value").cloned().unwrap_or(Value::Null);
        if let Some(err) = val.get("__blade_err").and_then(|e| e.as_str()) {
            return Ok(VisionShot::error(err.to_string()));
        }
        if !val.is_object() {
            return Ok(VisionShot::error(format!(
                "vision crop target not found or zero-sized ({})",
                if !crop_ref.is_empty() {
                    crop_ref
                } else {
                    crop_sel
                }
            )));
        }
        note.push_str(&format!(
            " (cropped to {})",
            if !crop_ref.is_empty() {
                crop_ref
            } else {
                crop_sel
            }
        ));
        Some(val)
    } else {
        None
    };

    if marks {
        // Refresh the structural model right before painting badges so refs
        // match the live DOM even if the page changed since the last capture.
        let _ = page.recapture().await;
        // V14: Set-of-Marks. Paint numbered ref badges on
        // visible elements — the refs match the structural
        // model exactly, so a vision-capable agent can say
        // "click e5" and the act tool just works.
        let items: Vec<(String, String)> = page
            .model()
            .elements()
            .iter()
            .map(|e| (e.ref_id.clone(), e.raw.sig.clone()))
            .collect();
        let items_js = serde_json::to_string(&items)?;
        let overlay = "((items)=>{".to_string()
            + "const d=document;if(!d||!d.body)return 0;"
            + &crate::page::perception::JS_PREAMBLE
            // Never remove a page-owned node merely because its ID matches.
            + &format!("const id={overlay_id};if(d.getElementById(id))throw new Error('marks ID collision');")
            + "const ov=d.createElement('div');ov.id=id;"
            + "ov.style.cssText='position:fixed;inset:0;pointer-events:none;z-index:2147483647;';"
            + "const vw=innerWidth,vh=innerHeight;"
            + "const all=deepAll(d,sel);"
            + "const sigs=new Map();const counts={};"
            // Sig = '' frame prefix (main doc) | role | shortName | rank,
            // rank counted over ALL matches (vis-failing included) — matches
            // the capture script (V25c). Only vis-passing elements are mapped
            // for marking, but the rank counts everything so sigs agree.
            + "for(let i=0;i<all.length;i++){const n=all[i];const r=role(n);if(r==='hidden')continue;"
            + "const nm=name(n,false);const key=r+'\\u0000'+nm;counts[key]=(counts[key]||0)+1;"
            + "if(!vis(n))continue;"
            + "sigs.set('|'+r+'|'+nm+'|'+counts[key],n);}"
            + "let marked=0;"
            + "for(const[ref,sig]of items){const el=sigs.get(sig);if(!el)continue;"
            + "const rect=el.getBoundingClientRect();"
            + "if(rect.bottom<0||rect.top>vh||rect.right<0||rect.left>vw)continue;"
            + "const b=d.createElement('div');b.textContent=ref;"
            + "b.style.cssText='position:fixed;left:'+Math.max(0,rect.x+rect.width/2-12)+'px;top:'+Math.max(0,rect.y+rect.height/2-8)+'px;background:rgba(220,0,110,0.92);color:#fff;font:bold 11px/14px monospace;padding:0 4px;border-radius:3px;border:1px solid #fff;';"
            + "ov.appendChild(b);marked++;}"
            + "d.body.appendChild(ov);return marked;})(" + &items_js + ")";
        let res = page
            .cdp_ref()
            .send(
                "Runtime.evaluate",
                Some(json!({
                    "expression": overlay,
                    "returnByValue": true,
                })),
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            let msg = exc
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(|d| d.as_str())
                .unwrap_or("overlay failed");
            note.push_str(&format!(
                " (marks overlay error: {})",
                crate::platform::truncate_utf8(msg, 120)
            ));
        } else {
            overlay_installed = true;
            let marked = res
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            note.push_str(&format!(
                " ({marked} elements marked; badge refs match the structural model)"
            ));
        }
    }

    let mut params = json!({ "format": cdp_format });
    if let Some(q) = quality {
        if cdp_format != "png" {
            params["quality"] = json!(q);
        }
    }
    if full_page {
        params["captureBeyondViewport"] = json!(true);
        note.push_str(" (full page)");
    }
    if let Some(c) = clip {
        params["clip"] = c;
        params["captureBeyondViewport"] = json!(true);
    }

    let cdp = page.cdp_ref();
    let result = cdp.send("Page.captureScreenshot", Some(params)).await;

    // Remove the overlay BEFORE processing the result —
    // the page must never keep our marks.
    if overlay_installed {
        let _ = page.cdp_ref().send("Runtime.evaluate", Some(json!({
            "expression": format!("(()=>{{const o=document.getElementById({overlay_id});if(o)o.remove();return true;}})()"),
            "returnByValue": true,
        }))).await;
    }

    match result {
        Ok(res) => {
            let data = res.get("data").and_then(|d| d.as_str()).unwrap_or("");
            Ok(shot_from_capture_fmt(data, &note, mime_type, ext))
        }
        // Propagate Closed and dead-tab errors so serve() can self-heal.
        Err(BladeError::Closed) => Err(BladeError::Closed),
        Err(e) if super::is_dead_tab_error(&e) => Err(e),
        Err(e) => Ok(VisionShot::error(format!("\u{2717} error: {e}"))),
    }
}

/// Inline a captured PNG, or offload it when oversized.
#[cfg(test)]
fn shot_from_capture(data: &str, note: &str) -> VisionShot {
    shot_from_capture_fmt(data, note, "image/png", "png")
}

fn shot_from_capture_fmt(
    data: &str,
    note: &str,
    mime_type: &'static str,
    ext: &'static str,
) -> VisionShot {
    if data.is_empty() {
        return VisionShot::error("Screenshot returned no data.".into());
    }
    // H2: multi-MB screenshots (tall pages, 4K full-page) inline
    // through the single stdout writer backpressure the whole
    // server (stdin unread, signals unhandled, idle timer frozen)
    // on a slow client. Offload big ones to an image artifact and
    // return the path; vision-capable agents read the file.
    if data.len() > INLINE_LIMIT {
        if let Some(bytes) = crate::cli::base64_decode(data) {
            if let Ok(path) = crate::artifacts::write_artifact_bytes(&bytes, ext) {
                return VisionShot {
                    text: format!(
                        "screenshot{note} ({} KB — too large to inline, saved to {path})",
                        bytes.len() / 1024
                    ),
                    image: None,
                    mime_type,
                    ext,
                    image_path: Some(path),
                    is_error: false,
                };
            }
        }
    }
    VisionShot {
        text: format!("screenshot{note}"),
        image: Some(data.to_string()),
        mime_type,
        ext,
        image_path: None,
        is_error: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An oversized capture is saved by the handler; the path must come back
    /// as a field (the CLI maps it to `image_path`), while the MCP response
    /// keeps its exact text-only shape.
    #[test]
    fn oversized_capture_returns_its_saved_path() {
        // 1,000,000 base64 chars → 750,000 PNG-sized bytes, over the limit.
        let data = "AAAA".repeat(250_000);
        assert!(data.len() > INLINE_LIMIT);
        let shot = shot_from_capture(&data, "");
        let path = shot.image_path.clone().expect("saved path returned");
        assert!(shot.image.is_none() && !shot.is_error);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 750_000);
        assert!(shot.text.contains(&path), "{}", shot.text);

        let v = vision_response(Some(json!(7)), shot);
        assert_eq!(v["id"], 7);
        let content = v["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "no inline image for an offloaded capture");
        assert!(content[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("screenshot (732 KB — too large to inline, saved to "));
        assert!(v["result"].get("isError").is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn small_and_failed_captures_keep_their_mcp_shape() {
        let v = vision_response(
            None,
            shot_from_capture("iVBORw0KGgo=", " (3 elements marked)"),
        );
        assert_eq!(
            v,
            json!({"jsonrpc":"2.0","id":null,"result":{"content":[
                {"type":"text","text":"screenshot (3 elements marked)"},
                {"type":"image","data":"iVBORw0KGgo=","mimeType":"image/png"}
            ]}})
        );
        let v = vision_response(None, shot_from_capture("", ""));
        assert_eq!(
            v,
            json!({"jsonrpc":"2.0","id":null,"result":{"content":[
                {"type":"text","text":"Screenshot returned no data."}
            ],"isError":true}})
        );
    }
}
