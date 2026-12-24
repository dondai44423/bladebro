//! Runtime-structural perception: capture the live DOM as actionable elements.
//!
//! The thesis (decision D7): we read the live DOM and infer semantics from the
//! markup itself — not from the browser's accessibility tree, which was built
//! for screen readers and lies on poorly-annotated pages. A `<div role=button>`
//! with no ARIA name still gets a name from its text; a hidden error `<div>`
//! still appears because it exists in the DOM.
//!
//! We inject one script via `Runtime.evaluate` (with `returnByValue`) that
//! walks the document, computes a *semantic* role + name for each interactive
//! element, filters to visible+actionable ones, and returns a compact array.
//! This is a single CDP round-trip and lets us compute the stability signature
//! in-page (where the real DOM lives), not re-derive it in Rust from a raw tree.
//!
//! The page-side JS lives in `js/` — one file per `JS_*` const, embedded with
//! `include_str!`; the tests `node --check` every assembled script.
//!
//! Module map: this file is the capture core — the descriptor types
//! (`RawElement` / `SelectOptions` / `PageCapture`), the shared JS fragments,
//! the capture script and `capture`. Children: `wait` (load / DOM-quiet /
//! network-aware settles), `consent` (cookie-wall handling), `block`
//! (challenge detection + remediation ladder), `content` (text / markdown /
//! outline read modes).

use serde::Deserialize;
use std::sync::LazyLock;
use std::time::Duration;

use crate::cdp::CdpSession;
use crate::error::{BladeError, Result};

mod block;
mod consent;
mod content;
mod wait;

pub(crate) use self::consent::dismiss_consent_detailed;
pub(crate) use self::wait::{dom_quiet, wait_for_settle_adaptive};
pub use self::{
    block::{detect_block, remediation_ladder},
    consent::{dismiss_consent, dismiss_consent_with_stored},
    content::{capture_content, capture_markdown, capture_markdown_scoped, capture_outline},
    wait::{re_settle, wait_for_load, wait_for_settle, wait_for_settle_with_network},
};

/// The compact descriptor of one actionable element as captured from the page.
///
/// `ref` is NOT assigned here — the stabilizer (`refs.rs`) assigns stable refs
/// by matching across captures. Here we only carry the identity + signature +
/// live state needed to (a) stabilize and (b) act later.
#[derive(Debug, Clone, Deserialize)]
pub struct RawElement {
    pub tag: String,
    /// Inferred semantic role: `button`/`link`/`textbox`/`checkbox`/`radio`/
    /// `combobox`/`tab`/`menuitem`/`switch`/`slider`/`file`/`color`/`generic`.
    pub role: String,
    #[serde(default)]
    pub name: String,
    /// Input `type` for `<input>`, the `<select>` multiple flag, etc.
    #[serde(default, rename = "type")]
    pub element_type: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    /// For `<select>` elements: the captured option list (visible labels +
    /// submitted values), so the agent can pick an option without guessing
    /// (#21). `None` for everything that is not a select.
    #[serde(default)]
    pub options: Option<SelectOptions>,
    #[serde(default)]
    pub disabled: bool,
    /// Present only for checkbox/radio.
    #[serde(default)]
    pub checked: Option<bool>,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    /// `required` attribute on form elements.
    #[serde(default)]
    pub required: bool,
    /// Native constraint name or an explicit ARIA error, never field text.
    #[serde(default)]
    pub invalid: Option<String>,
    #[serde(default)]
    pub focused: bool,
    /// `aria-haspopup` is set — this element opens a menu/dropdown.
    #[serde(default, rename = "haspopup")]
    pub has_popup: bool,
    /// Nearest ancestor landmark role (nav/main/banner/footer/aside/search/dialog).
    /// `None` = default content area.
    #[serde(default)]
    pub landmark: Option<String>,
    /// `[x, y, w, h]` viewport-relative CSS pixels (already adjusted for
    /// ancestor iframe offsets).
    #[serde(rename = "box")]
    pub box_: [f64; 4],
    /// Stability signature: `role|name|ordinal` where ordinal is the index of
    /// this element among same role+name elements in document order. Stable
    /// across re-renders that preserve the element set, even if DOM order of
    /// *other* elements shifts.
    pub sig: String,
    /// Frame path: list of iframe indices from the top document down.
    /// Empty `[]` = top document. `[0]` = first iframe in top doc.
    /// `[1, 0]` = first iframe inside the second iframe in top doc.
    #[serde(default)]
    pub frame: Vec<usize>,
    /// True if this element lives inside an open shadow root (W2). Debug aid;
    /// coordinate and sig handling are identical to light-DOM elements since
    /// shadow DOM does not create a new coordinate space (unlike iframes).
    #[serde(default)]
    pub shadow: bool,
    /// Structural identity fingerprint: FNV-1a hash over (ancestor chain +
    /// tag + first-3-child tags + type/name/testid attrs). Survives DOM
    /// re-renders that preserve structure even when text content changes
    /// (React/Vue/Angular re-renders, counter updates, live region swaps).
    /// Zero for scars from pre-fingerprint builds (backwards compat).
    #[serde(default)]
    pub fingerprint: u64,
    /// Connected but NOT rendered yet: the empty-computed-style signature of
    /// a light-DOM child not assigned to any slot (site components mid-mount,
    /// e.g. reddit's composer). `box` is the nearest rendered ancestor's; the
    /// element is surfaced so the agent knows it is coming, but it cannot be
    /// clicked until it mounts.
    #[serde(default)]
    pub pending: bool,
    /// Nearest distinguishing container chain (`span.option.error <
    /// form.toggle.del-button`). Shown in filter/find output to disambiguate
    /// identical names; computed live, never part of the sig.
    #[serde(default)]
    pub ctx: String,
}

/// Options of a `<select>` element as captured for the agent (#21): the
/// visible labels plus the submitted values (which are never visible as page
/// text), so `act select` is a choice, not a guess.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct SelectOptions {
    /// Position of the selected option within the captured items (-1 = none).
    #[serde(default)]
    pub sel: i64,
    /// Total option count on the live element (may exceed `items.len()` when
    /// the capture cap kicked in).
    #[serde(default)]
    pub total: usize,
    /// `(text, value)` pairs in DOM order, capped by the capture script.
    #[serde(default)]
    pub items: Vec<(String, String)>,
}

impl SelectOptions {
    /// Agent-facing option tokens: `text`, or `text=value` when the submitted
    /// value differs from the visible text; the selected option is prefixed
    /// `»`. Shows at most `max` options.
    ///
    /// Returns `(tokens, hidden)` — `hidden` is how many options exist beyond
    /// the ones shown.
    pub fn tokens(&self, max: usize) -> (Vec<String>, usize) {
        let fmt = |t: &str, v: &str| -> Option<String> {
            match (t.is_empty(), v.is_empty() || v == t) {
                (true, true) => None,
                (true, false) => Some(format!("={v}")),
                (false, true) => Some(t.to_string()),
                (false, false) => Some(format!("{t}={v}")),
            }
        };
        let sel_idx = usize::try_from(self.sel).ok();
        let sel_beyond = sel_idx.is_some_and(|idx| idx >= max && idx < self.items.len());
        let take_n = if sel_beyond && max > 1 { max - 1 } else { max };
        let mut out = Vec::new();
        for (i, (t, v)) in self.items.iter().take(take_n).enumerate() {
            let Some(base) = fmt(t, v) else {
                continue;
            };
            out.push(if i as i64 == self.sel {
                format!("»{base}")
            } else {
                base
            });
        }
        // Always surface the currently selected option even when it sits past
        // the display cap (e.g. country #185 in a 200-option <select>).
        if sel_beyond {
            if let Some((t, v)) = sel_idx.and_then(|idx| self.items.get(idx)) {
                if let Some(base) = fmt(t, v) {
                    out.push(format!("»{base}"));
                }
            }
        }
        let hidden = self.total.saturating_sub(out.len());
        (out, hidden)
    }
}

/// The full capture: page identity + every actionable element.
#[derive(Debug, Clone, Deserialize)]
pub struct PageCapture {
    pub url: String,
    #[serde(default)]
    pub title: String,
    /// `document.readyState`: `loading` / `interactive` / `complete`.
    #[serde(default, rename = "readyState")]
    pub ready_state: String,
    /// DOM mutations observed since the previous capture (0 unless the
    /// mutation watcher was installed before an action). Lets verdicts
    /// detect effects on non-actionable content (text swaps, counters).
    #[serde(default)]
    pub muts: i64,
    #[serde(default)]
    pub elements: Vec<RawElement>,
}

impl PageCapture {
    /// A coarse page phase derived from `readyState` + element presence.
    /// Refined later by scene detection (modal/error awareness).
    pub fn phase(&self) -> &'static str {
        match self.ready_state.as_str() {
            "interactive" => "interactive",
            "complete" => "ready",
            _ => "loading",
        }
    }

    /// The capture returned when the page did not answer the read (the
    /// evaluate timed out on a busy main thread, or the execution context
    /// was mid-transition and returned nothing). It observed nothing:
    /// [`LivePageModel::ingest`](super::LivePageModel::ingest) keeps the
    /// previous state instead of treating it as a blank page.
    pub fn unanswered() -> Self {
        PageCapture {
            url: String::new(),
            title: String::new(),
            ready_state: "loading".into(),
            muts: 0,
            elements: Vec::new(),
        }
    }

    /// True for [`PageCapture::unanswered`]: an answered capture always
    /// carries `location.href`, which is never empty (`about:blank` at least).
    pub fn is_unanswered(&self) -> bool {
        self.url.is_empty()
    }
}

// ---- shared JS fragments (used by both capture + find-by-sig scripts) ----

/// CSS selector for all potentially-actionable elements.
///
/// `[role="option"]` (G01): ARIA listbox options are real click targets —
/// omitting them made visible options unaddressable by selector/text/ref.
/// `label` (G01): labels are counted so the proxy resolver can see them;
/// `role()` collapses every label that does NOT proxy for a hidden
/// checkbox/radio to `'hidden'`, so only genuine proxies survive the
/// universe in every consumer (capture, find, sig, marks, eval-with-ref).
pub const JS_SELECTOR: &str = r#"a[href], area[href], button, input, select, textarea, summary, [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"], [role="button"], [role="link"], [role="checkbox"], [role="radio"], [role="tab"], [role="menuitem"], [role="menuitemcheckbox"], [role="menuitemradio"], [role="switch"], [role="textbox"], [role="searchbox"], [role="combobox"], [role="slider"], [role="spinbutton"], [role="treeitem"], [popovertarget], [onclick], [role="option"], label"#;

/// Visibility check: returns false for zero-size, display:none, visibility:hidden, opacity:0.
pub const JS_VIS_FN: &str = include_str!("js/vis_fn.js");

/// Label-proxy resolution (G01): `lp(n)` returns the hidden checkbox/radio a
/// visible `<label>` stands in for, else null. Defined BEFORE role() — role()
/// maps eligible labels to their control's role and everything else to
/// 'hidden', which is the single filter every element universe already honors.
pub const JS_LP_FN: &str = include_str!("js/label_proxy.js");

/// Toggle-state snapshot (`stateOf`): checked / aria-selected / aria-checked
/// for checkable controls, label proxies and ARIA options — the readback the
/// click verdicts use. Depends on lp().
pub const JS_STATE_FN: &str = include_str!("js/state_fn.js");

/// Escapes a string for safe interpolation into a CSS attribute selector.
pub const JS_ESC_FN: &str = include_str!("js/esc_fn.js");

/// Resolves the nearest ancestor landmark role for an element.
/// Returns a short label (nav/main/banner/footer/aside/search/dialog) or
/// an aria-label for labelled regions, or null for the default content area.
pub const JS_LANDMARK_FN: &str = include_str!("js/landmark_fn.js");

/// Infers semantic role from markup (tag + role attribute + input type).
pub const JS_ROLE_FN: &str = include_str!("js/role_fn.js");

// Label map cache, one per document, held in a WeakMap so nothing is added
// to the DOM (an expando would be a stealth tell). Built lazily on first use
// and reused — this removes the per-element `querySelector('label[for=…]')`
// that made name resolution O(n²) on id-heavy pages, which is what lets the
// capture compute names for ALL elements (needed for stable sigs) cheaply.
pub const JS_LABEL_CACHE: &str = include_str!("js/label_cache.js");

/// Resolves an element's accessible name through the full fallback chain.
/// `includeValue` controls whether the element's `value` is used as a last
/// resort — it should be `true` for display (the agent sees the current value)
/// but `false` for the stability signature (typing changes the value, which
/// must NOT change the element's identity).
pub const JS_NAME_FN: &str = include_str!("js/name_fn.js");

/// Nearest distinguishing container chain ("ctx"): up to two hops of
/// notable ancestors (data-*/id/aria-label/class), used to disambiguate
/// identical names - `a.yes` under `form.toggle.del-button` vs under
/// `form.toggle.sendreplies-button`. Rendered in filter/find output only;
/// the default model view stays lean. Composed-tree walk (crosses shadow
/// hosts), capped, best-effort.
pub const JS_CTX_FN: &str = include_str!("js/ctx_fn.js");

/// Bounded visible-tree traversal for reads/conditions, including same-origin
/// frames. Separate from deepAll: refs depend on per-document collection.
pub(crate) const JS_READ_TREE: &str = include_str!("js/read_tree.js");

/// The shared preamble: just the selector + helper functions.
/// Each script (capture, find-by-sig) sets up its own document context,
/// node list, and counts — necessary because frame walking needs different
/// setup per use case.
pub static JS_PREAMBLE: LazyLock<String> = LazyLock::new(|| {
    "const sel='".to_string()
        + JS_SELECTOR
        + "';"
        + JS_VIS_FN
        + JS_LP_FN
        + JS_STATE_FN
        + JS_ESC_FN
        + JS_ROLE_FN
        + JS_LABEL_CACHE
        + JS_NAME_FN
        + JS_LANDMARK_FN
        + JS_CTX_FN
        + JS_DEEP_ALL
        + JS_FNV_FN
        + JS_NC_FN
});

// Shadow-piercing collector (W2). `document.querySelectorAll(sel)` cannot see
// inside shadow roots, so actionable elements in open shadow trees (YouTube,
// Salesforce, most Web Component apps) were invisible. deepAll walks the light
// DOM and recurses into every open `shadowRoot`, returning a flat element list.
// Closed shadow roots are unreachable by JS (a hard platform restriction), but
// their host is still visible so coordinate clicks keep working. The ORDER is
// deterministic (light matches, then each shadow tree in host order), and every
// consumer (capture, find_by_sig, find_by_text, marks) uses deepAll, so per-name
// rank sigs stay consistent. Shadow elements share the top document's
// coordinate space, so no iframe-style offset is needed.
pub const JS_DEEP_ALL: &str = include_str!("js/deep_all.js");

/// FNV-1a 32-bit hash — fast, deterministic, good enough for identity.
/// Chosen over SHA/MD5 because it is pure arithmetic (no string lookup
/// tables), inlined into the capture loop (one pass over the input), and
/// 32 bits is sufficient since the sig ranks are the primary identity.
pub const JS_FNV_FN: &str = include_str!("js/fnv_fn.js");

/// Ancestor chain string: `tag[index]>tag[index]>...` up to 10 levels.
/// Captures the element's structural position in the DOM so that a re-render
/// preserving structure (React/Vue) leaves the fingerprint unchanged even
/// when the element's text, class, or id mutates.
pub const JS_NC_FN: &str = include_str!("js/nc_fn.js");

// ---- capture script ----

/// The injected capture script. One expression returning an object via
/// `returnByValue`. Walks same-origin iframes recursively, computing
/// viewport-relative coordinates by accumulating ancestor iframe offsets.
/// Cross-origin iframes are silently skipped (contentDocument throws).
static CAPTURE_SCRIPT: LazyLock<String> = LazyLock::new(|| {
    "(()=>{"
        .to_string()
        + "const d=document;if(!d)return null;"
        // A document without a body still answered: an SVG or XML file
        // opened directly never gets one, and an HTML page mid-parse has
        // none yet. Report its url and readyState with no elements; `null`
        // would read as an unanswered (busy) page and keep showing the
        // previous page's refs.
        + "if(!d.body)return{url:location.href,title:d.title||'',readyState:d.readyState,muts:0,elements:[]};"
        + &JS_PREAMBLE
        + include_str!("js/select_options.js")
        + include_str!("js/validity.js")
        + "const out=[];"
        // Viewport culling (V25c): only capture elements in or near the
        // viewport. An agent can only click what it can see; off-screen
        // elements are reachable via see find= or self-healing refs (click
        // scrolls into view). On link-dense pages (Wikipedia: thousands of
        // <a>) this cuts capture from ~3000 nodes to ~100 — the difference
        // between a 5.6s and a ~0.25s capture — AND shrinks the default
        // model (fewer tokens). Margin is generous to reduce scroll flap.
        + "const VH=window.innerHeight||800;const VM=Math.round(VH*1.5);"
        + "function cap(doc,fp,ox,oy,active=true){"
        + "let focus=active?doc.activeElement:null;while(focus&&focus.shadowRoot&&focus.shadowRoot.activeElement)focus=focus.shadowRoot.activeElement;"
        // Sig scheme (V25c): sig = framePath | role | shortName | rank, where
        // rank is the element's ordinal among SAME-role+name elements in its
        // OWN frame, counted over ALL selector matches (visible or not,
        // on-screen or not). Because the rank is GLOBAL per frame and derived
        // from document order, it is stable across SCROLLS (document order
        // never changes) AND across insertions of differently-named elements.
        // Only PRECEDING nodes affect a rank. Walk back over the offscreen
        // tail before doing name, label or signature work. Check each box:
        // fixed controls can follow thousands of below-fold links.
        + "const fps=fp.join(',');"
        + "const ifs=[];const all=deepAll(doc,sel,ifs);"
        + "const outside=r=>r.height>0&&(r.y+oy+r.height < -VM||r.y+oy>VH+VM);"
        + "let end=all.length;while(end&&outside(all[end-1].getBoundingClientRect()))end--;"
        + "var pendN=0;"
        + "const counts={};"
        + "for(let i=0;i<end;i++){"
        + "const n=all[i];"
        + "const r=role(n);if(r==='hidden')continue;"
        + "const snm=name(n,false);"
        + "const key=r+'\\u0000'+snm;counts[key]=(counts[key]||0)+1;const rank=counts[key];"
        // Cull: only serialize elements in or near the viewport. Off-screen
        // elements were still COUNTED above (stable rank) but skip the box +
        // vis work. Reachable via see find= or self-heal (click scrolls).
        + "const rect=n.getBoundingClientRect();"
        + "if(outside(rect))continue;"
        // Pending-mount capture (W3): an editable control that is CONNECTED
        // but not rendered - the empty-computed-style signature of a light
        // child not assigned to any slot (site components mid-hydration,
        // e.g. reddit's shreddit-composer). Anchor it to the nearest rendered
        // ancestor and surface it with pending:true so the agent knows the
        // control exists and is coming (it cannot be clicked yet). Capped:
        // the class is transient and must never flood the model.
        + "if(!vis(n,rect)){"
        + "if(pendN<5&&r==='textbox'){try{var _pd='';try{_pd=getComputedStyle(n).display;}catch(_e){}"
        + "if(_pd===''){var _anc=n,_ab=null;for(var _ai=0;_ai<8&&_anc;_ai++){var _ar=null;try{_ar=_anc.getBoundingClientRect();}catch(_e2){}if(_ar&&_ar.width>0&&_ar.height>0){_ab=_ar;break;}_anc=_anc.parentElement||(_anc.getRootNode&&_anc.getRootNode().host)||null;}"
        + "if(_ab){var _ayp=_ab.y+oy;if(_ayp+_ab.height>=-VM&&_ayp<=VH+VM){var _pnm=snm||(n.tagName==='INPUT'&&n.type!=='password'&&typeof n.value==='string'&&n.value.trim()?preview(n.value.trim(),60):'');if(_pnm){"
        + "var _pkids=n.children&&n.children.length?Array.prototype.slice.call(n.children,0,3).map(function(c){return c.tagName.toLowerCase();}).join(','):'';"
        + "var _pcst=(n.type||'')+','+(n.name||'')+','+(n.getAttribute('data-testid')||'');"
        + "var _pfp=fnv(nc(n)+','+n.tagName.toLowerCase()+','+_pkids+'|'+_pcst);pendN++;"
        + "out.push({tag:n.tagName.toLowerCase(),role:r,name:_pnm,type:n.type||null,value:null,disabled:false,checked:null,href:null,placeholder:n.placeholder||null,required:false,haspopup:false,landmark:landmarkOf(n),box:[Math.round(_ab.x+ox)||0,Math.round(_ab.y+oy)||0,Math.round(_ab.width)||0,Math.round(_ab.height)||0],sig:fps+'|'+r+'|'+snm+'|'+rank,fingerprint:_pfp,shadow:n.getRootNode()!==doc,frame:fp,ctx:ctxOf(n),pending:true});"
        + "}}}}}catch(_e3){}}"
        + "continue;}"
        // Avoid calling name(n,true) twice: snm is already computed with includeValue=false,
        // and includeValue only activates when snm is empty on an <input>.
        + "const nm=snm||(n.tagName==='INPUT'&&n.type!=='password'&&typeof n.value==='string'&&n.value.trim()?preview(n.value.trim(),60):'');"
        + "const lpc=lp(n)||n;"
        + "const _ac=lpc.getAttribute&&lpc.getAttribute('aria-checked');"
        + "const _chk=(r==='checkbox'||r==='radio'||r==='switch')?(_ac!=null?_ac==='true':!!lpc.checked):null;"
        + "const _dis=!!lpc.disabled||!!(lpc.matches&&lpc.matches(':disabled'))||(lpc.getAttribute&&lpc.getAttribute('aria-disabled')==='true')||(n.getAttribute&&n.getAttribute('aria-disabled')==='true');"
        // Structural identity fingerprint (D48): hash of ancestor chain +
        // tag + first children + identity attrs. Survives re-renders that
        // keep structure but change text/class values (React, Vue, Angular).
        // Computed here (in JS) so we don't serialize ancestor chains.
        + "const _kids=n.children&&n.children.length?Array.prototype.slice.call(n.children,0,3).map(c=>c.tagName.toLowerCase()).join(','):'';"
        + "const _cust=(n.type||'')+','+(n.name||'')+','+(n.getAttribute('data-testid')||'');"
        + "const _fp=fnv(nc(n)+','+n.tagName.toLowerCase()+','+_kids+'|'+_cust);"
        + "out.push({tag:n.tagName.toLowerCase(),role:r,name:nm,type:n.type||null,"
        + "value:n.isContentEditable?(preview((n.innerText||n.textContent||'').replace(/\\s+/g,' ').trim(),200)||null):(typeof n.value==='string'&&n.value.length>0?preview(n.value,200):null),"
        + "disabled:_dis,"
        + "checked:_chk,"
        // An SVG <a href> matches `a[href]`, but its `.href` is an
        // SVGAnimatedString object, not a string: returned by value it
        // serialized as `{}` and failed the WHOLE capture ("invalid type:
        // map, expected a string") on any page with a linked chart or icon.
        // Non-string `.href` resolves the attribute against the element's
        // base URL, exactly as an HTML anchor's `.href` does.
        + "href:(function(){var h=n.getAttribute&&n.getAttribute('href');if(h==null)return null;if(h.charAt(0)==='#')return h;if(typeof n.href==='string')return n.href||null;try{return new URL(h,n.baseURI).href;}catch(_e){return h||null;}})(),placeholder:n.placeholder||null,"
        + "options:n.tagName==='SELECT'?selectOptions(n):null,"
        + "required:!!lpc.required||lpc.getAttribute('aria-required')==='true'||n.getAttribute('aria-required')==='true',"
        + "invalid:invalidReason(lpc),focused:(n===focus||lpc===focus)||undefined,"
        + "haspopup:!!n.getAttribute('aria-haspopup'),"
        + "landmark:landmarkOf(n),"
        + "box:[Math.round(rect.x+ox)||0,Math.round(rect.y+oy)||0,Math.round(rect.width)||0,Math.round(rect.height)||0],"
        + "sig:fps+'|'+r+'|'+snm+'|'+rank,"
        + "fingerprint:_fp,"
        + "shadow:n.getRootNode()!==doc,"
        + "frame:fp,ctx:ctxOf(n),pending:false});"
        + "}"
        + "for(let i=0;i<ifs.length;i++){"
        + "try{const fdoc=ifs[i].contentDocument;if(fdoc&&fdoc.body){"
        + "const ir=ifs[i].getBoundingClientRect();"
        + "if(!vis(ifs[i],ir))continue;const style=getComputedStyle(ifs[i]);"
        + "cap(fdoc,[...fp,i],ox+ir.x+(ifs[i].clientLeft||0)+(parseFloat(style.paddingLeft)||0),oy+ir.y+(ifs[i].clientTop||0)+(parseFloat(style.paddingTop)||0),focus===ifs[i]);"
        + "}}catch(e){}}"
        + "}"
        + "cap(d,[],0,0);"
        + "const __mc=window[Symbol.for('m')];const __m=__mc?__mc.n:0;if(__mc)__mc.n=0;"
        + "return{url:location.href,title:d.title||'',readyState:d.readyState,muts:__m,elements:out};"
        + "})()"
});

// ---- capture function ----

// Transfer a single string through CDP. Large lists of control objects
// otherwise get serialized property by property in Chrome and allocated
// as an intermediate tree of maps in the CDP reader.
static CAPTURE_WIRE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{}({})",
        include_str!("js/capture_wire.js"),
        *CAPTURE_SCRIPT
    )
});

/// Run the capture script against `cdp` and parse the result.
///
/// Returns a raw observation from an isolated world. Ref stabilization
/// and diffing happen after the read. Runtime events need not be enabled.
pub async fn capture(cdp: &CdpSession) -> Result<PageCapture> {
    // Use a shorter timeout than the default 30s — if the execution
    // context is in transition (e.g. after a form-submit navigation to a
    // JSON response page), Runtime.evaluate can hang. Return an unanswered
    // capture on timeout instead of erroring after 30s.
    let res = cdp
        .eval_isolated_with_timeout(&CAPTURE_WIRE, true, false, Duration::from_secs(10))
        .await;

    let mut res = match res {
        Ok(v) => v,
        // A dead tab/browser is not a page state: `Closed` is the error the
        // MCP and daemon loops self-heal on. Swallowing it reported a blank
        // "loading" page and hid the death from the relaunch path.
        Err(BladeError::Closed) => return Err(BladeError::Closed),
        // Execution context not ready (page in transition) or a busy main
        // thread: the page did not answer. Not an error for the caller, but
        // not a page state either - the model keeps its previous read.
        Err(_) => return Ok(PageCapture::unanswered()),
    };

    // Runtime.evaluate → { result: { type, value }, exceptionDetails? }
    if let Some(exc) = res.get("exceptionDetails") {
        let msg = exc
            .get("exception")
            .and_then(|e| e.get("description"))
            .and_then(|d| d.as_str())
            .or_else(|| exc.get("text").and_then(|t| t.as_str()))
            .unwrap_or("unknown page exception");
        return Err(BladeError::Other(format!("page capture failed: {msg}")));
    }

    let value = res
        .pointer_mut("/result/value")
        .map(serde_json::Value::take);

    // No value means there was no document to read (a body-less document
    // answers with its url - see the script). Same unanswered capture.
    match value {
        Some(serde_json::Value::Null) | None => Ok(PageCapture::unanswered()),
        Some(serde_json::Value::String(data)) if data == "null" => Ok(PageCapture::unanswered()),
        Some(serde_json::Value::String(data)) => {
            let mut parsed: PageCapture = serde_json::from_str(&data)?;
            // Chrome internal pages (chrome://, chrome-extension://, about:*
            // except about:blank) expose their own shadow-DOM UI, which the
            // W2 shadow piercing would otherwise turn into phantom actionable
            // elements (e.g. chrome://new-tab-page yields ~15). Automating a
            // browser-internal page is never the intent, so surface none.
            if is_internal_page(&parsed.url) {
                parsed.elements.clear();
            }
            Ok(parsed)
        }
        Some(_) => Err(BladeError::Other(
            "page capture returned an unexpected payload".into(),
        )),
    }
}

/// True for browser-internal pages whose own UI must not be captured as
/// actionable elements. `about:blank` — in ALL its URL shapes, fragments
/// and queries included (`about:blank#route`) — is an ordinary empty page:
/// agents inject their own DOM into it, so its elements must never be
/// wiped just because a same-document navigation added a fragment.
fn is_internal_page(url: &str) -> bool {
    url.starts_with("chrome://")
        || url.starts_with("chrome-extension://")
        || url.starts_with("devtools://")
        || url.starts_with("edge://")
        || (url.starts_with("about:") && !is_about_blank(url))
}

/// `about:blank` plus its same-document-navigation shapes (fragment/query).
fn is_about_blank(url: &str) -> bool {
    url == "about:blank" || url.starts_with("about:blank#") || url.starts_with("about:blank?")
}

#[cfg(test)]
mod internal_page_tests {
    use super::is_internal_page;

    #[test]
    fn about_blank_shapes_are_capturable() {
        // A pushState fragment on about:blank wiped every captured element
        // ("0 actionable" against a live DOM): all these shapes are
        // ordinary empty pages, never browser chrome.
        assert!(!is_internal_page("about:blank"));
        assert!(!is_internal_page("about:blank#route"));
        assert!(!is_internal_page("about:blank#/spa/route?q=1"));
        assert!(!is_internal_page("about:blank?q=1"));
        assert!(!is_internal_page("http://127.0.0.1/x"));
        assert!(!is_internal_page("https://example.com/#/"));
        assert!(!is_internal_page("file:///tmp/x.html"));
        assert!(!is_internal_page("data:text/html,<b>x</b>"));
    }

    #[test]
    fn browser_internal_pages_stay_uncapturable() {
        assert!(is_internal_page("chrome://newtab"));
        assert!(is_internal_page("chrome-extension://abc/x.html"));
        assert!(is_internal_page("devtools://devtools/x"));
        assert!(is_internal_page("edge://settings"));
        assert!(is_internal_page("about:srcdoc"));
        assert!(is_internal_page("about:newtab"));
    }
}

#[cfg(test)]
mod script_syntax_tests {
    //! Guards the injected page scripts against syntax errors. A broken
    //! capture script disables every page operation at once; `node --check`
    //! catches that at test time instead of live time. Skipped (with a
    //! notice) when node is not installed — the driver itself never needs it.

    use std::process::{Command, Stdio};

    fn node_check(name: &str, js: &str) {
        let has_node = Command::new("node")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !has_node {
            eprintln!("node not available — skipping {name} syntax check");
            return;
        }
        let path = std::env::temp_dir().join(format!("bladebro-js-check-{name}.js"));
        std::fs::write(&path, js).expect("write js fixture");
        let out = Command::new("node")
            .arg("--check")
            .arg(&path)
            .output()
            .expect("run node --check");
        let _ = std::fs::remove_file(&path);
        assert!(
            out.status.success(),
            "{name} has a JS syntax error:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// Run a JS file with node; None (with a notice) when node is missing.
    fn node_exec(name: &str, js: &str) -> Option<std::process::Output> {
        let has_node = Command::new("node")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !has_node {
            eprintln!("node not available — skipping {name}");
            return None;
        }
        let path = std::env::temp_dir().join(format!("bladebro-js-run-{name}.js"));
        std::fs::write(&path, js).expect("write js fixture");
        let out = Command::new("node").arg(&path).output().expect("run node");
        let _ = std::fs::remove_file(&path);
        Some(out)
    }

    #[test]
    fn capture_script_is_valid_js() {
        node_check("capture", &super::CAPTURE_WIRE);
    }

    /// An SVG `<a href>` matches the `a[href]` selector and role() calls it a
    /// link, but its `.href` is an SVGAnimatedString object, not a string.
    /// Serialized as `{}`, it failed the whole capture with "JSON error:
    /// invalid type: map, expected a string" - nav/see/attach all errored on
    /// any page with a linked chart. Runs the REAL capture script against a
    /// stub DOM and parses its result exactly like `capture()` does.
    #[test]
    fn capture_svg_link_href_is_a_string() {
        let src = serde_json::to_string(&*super::CAPTURE_WIRE).expect("serialize capture");
        let js = format!(
            r#"const S = {src};
globalThis.window = globalThis;
globalThis.innerHeight = 800;
globalThis.location = {{ href: 'http://fixture.test/page' }};
globalThis.getComputedStyle = () => ({{ display: 'inline', visibility: 'visible', opacity: '1' }});
// SVGAnimatedString: values live on the prototype, so returnByValue
// serializes it as an empty object.
const anim = (v) => Object.create({{ get baseVal() {{ return v; }}, get animVal() {{ return v; }} }});
const doc = {{ title: 'fixture', readyState: 'complete' }};
const el = (tag, href, text, abs) => ({{
  nodeType: 1, tagName: tag, ownerDocument: doc, parentElement: null, id: '',
  baseURI: 'http://fixture.test/page', children: [],
  childNodes: [{{ nodeType: 3, textContent: text }}],
  attrs: {{ href }}, href: abs,
  getAttribute(k) {{ return this.attrs[k] === undefined ? null : this.attrs[k]; }},
  closest() {{ return null; }}, getRootNode() {{ return doc; }},
  getBoundingClientRect() {{ return {{ x: 10, y: 20, width: 60, height: 20 }}; }},
}});
const svgA = el('a', '/target', 'chart link', anim('/target'));
const htmlA = el('A', '/plain', 'plain link', 'http://fixture.test/plain');
doc.body = {{}};
doc.documentElement = {{}};
doc.querySelectorAll = (s) => (s === '*' || s === 'iframe' ? [] : [svgA, htmlA]);
globalThis.document = doc;
console.log((0, eval)(S));
"#
        );
        let Some(out) = node_exec("capture-svg-href", &js) else {
            return;
        };
        assert!(
            out.status.success(),
            "capture script threw:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let cap: super::PageCapture = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("capture result must parse: {e}"));
        let hrefs: Vec<_> = cap.elements.iter().map(|e| e.href.as_deref()).collect();
        assert_eq!(
            hrefs,
            [
                Some("http://fixture.test/target"),
                Some("http://fixture.test/plain")
            ]
        );
    }

    /// A document without a body (an SVG or XML file opened directly, an
    /// HTML page mid-parse) still answered the read: it must come back with
    /// its url, never as the unanswered capture that keeps the previous
    /// page's refs on screen behind a "busy" note.
    #[test]
    fn capture_of_a_bodyless_document_is_answered() {
        let src = serde_json::to_string(&*super::CAPTURE_SCRIPT).expect("serialize capture");
        let js = format!(
            r#"const S = {src};
globalThis.window = globalThis;
globalThis.location = {{ href: 'http://fixture.test/chart.svg' }};
globalThis.document = {{ title: 'chart', readyState: 'complete', body: null, documentElement: {{}} }};
console.log(JSON.stringify((0, eval)(S)));
"#
        );
        let Some(out) = node_exec("capture-bodyless", &js) else {
            return;
        };
        assert!(
            out.status.success(),
            "capture script threw:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let cap: super::PageCapture = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "a body-less document must answer with a capture, got {}: {e}",
                String::from_utf8_lossy(&out.stdout).trim()
            )
        });
        assert_eq!(cap.url, "http://fixture.test/chart.svg");
        assert_eq!(cap.phase(), "ready");
        assert!(cap.elements.is_empty());
    }

    /// Inline SVG children report LOWERCASE tagNames (`svg`, `style`), so
    /// skip lists written against uppercase HTML names never matched them:
    /// SVG `<style>` CSS and `<title>` text leaked into `see content`,
    /// markdown, text conditions and link names. Runs the REAL readers
    /// against one stub DOM.
    #[test]
    fn svg_children_stay_out_of_text_reads() {
        let content = super::content::content_expr(8000);
        let markdown = super::content::markdown_expr(8000, None).expect("markdown expr builds");
        let js = [
            r#"
const view = { getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1' }) };
globalThis.getComputedStyle = view.getComputedStyle;
globalThis.location = { href: 'http://fixture.test/a', hostname: 'fixture.test', pathname: '/a' };
const doc = { defaultView: view, title: '' };
const anim = (v) => Object.create({ get baseVal() { return v; } });
const T = (s) => ({ nodeType: 3, textContent: s });
const E = (tag, kids, extra) => {
  const e = Object.assign({
    nodeType: 1, tagName: tag, childNodes: kids, children: kids.filter(k => k.nodeType === 1),
    hidden: false, id: '', className: '', ownerDocument: doc, shadowRoot: null, parentElement: null,
    attrs: {}, getAttribute(k) { return this.attrs[k] === undefined ? null : this.attrs[k]; },
    hasAttribute(k) { return k in this.attrs; }, closest() { return null; },
  }, extra || {});
  for (const k of e.children) k.parentElement = e;
  return e;
};
// SVG-namespace elements: lowercase tagName, no `hidden`, className is an
// SVGAnimatedString.
const S = (tag, kids) => E(tag, kids, { hidden: undefined, className: anim(''), namespaceURI: 'http://www.w3.org/2000/svg' });
const icon = () => S('svg', [S('style', [T('.cls-1{fill:none;stroke:red}')]), S('title', [T('SVGTITLELEAK')]), S('rect', [])]);
// Icon link: the SVG carries only presentation CSS, so the name is the text.
const link = E('A', [S('svg', [S('style', [T('.ic{fill:blue}')]), S('rect', [])]), T('Search')], { attrs: { href: '/search' }, href: 'http://fixture.test/search', innerText: 'Search' });
const body = E('BODY', [E('P', [T('Body text here.')]), icon(), E('P', [link])], { innerHTML: 'x', innerText: 'Body text here. Search' });
doc.body = body;
doc.querySelector = () => null;
doc.querySelectorAll = () => [];
globalThis.document = doc;
let fail = 0;
const clean = (label, s) => {
  if (!/Body text here/.test(s) || /cls-1|\.ic\{|SVGTITLELEAK/.test(s)) { fail = 1; console.log('FAIL', label, JSON.stringify(s)); }
};
"#,
            "clean('content', ",
            content.as_str(),
            ");\nclean('markdown', ",
            markdown.as_str(),
            ");\n",
            super::JS_READ_TREE,
            "\nconst parts = []; walkReadTree(body, n => { if (n.nodeType === 3) parts.push(n.textContent); });\nclean('read-tree', parts.join(' '));\n",
            super::JS_LABEL_CACHE,
            super::JS_NAME_FN,
            r#"
const nm = name(link, false);
if (nm !== 'Search') { fail = 1; console.log('FAIL name', JSON.stringify(nm)); }
if (!fail) console.log('svg skip fixtures pass');
process.exit(fail);
"#,
        ]
        .concat();
        if let Some(out) = node_exec("svg-skip-fixtures", &js) {
            assert!(
                out.status.success(),
                "SVG children leaked into a text read:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// Element conditions (`wait`/`if`/`while element=`) must find a control
    /// the capture model shows. SVG-hosted controls (an `<svg role=button>`
    /// icon, a `<g role=button>` inside a chart) are in the model, so the read
    /// tree has to walk into inline SVG; only SVG's unrendered text (`<style>`
    /// CSS, `<title>`) stays out of text conditions. Runs the REAL condition
    /// expressions against a stub DOM.
    #[test]
    fn conditions_walk_inline_svg_but_skip_its_style_and_title() {
        let probe = |label: &str, expr: &str, want: bool| {
            format!(
                "{{const got=(0,eval)({});if(got!=={want}){{fail=1;console.log('FAIL',{},'got',got);}}}}\n",
                serde_json::to_string(expr).expect("serialize expr"),
                serde_json::to_string(label).expect("serialize label"),
            )
        };
        let mut js = String::from(
            r#"
const SVG_NS = 'http://www.w3.org/2000/svg';
const view = { getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1' }) };
globalThis.getComputedStyle = view.getComputedStyle;
const doc = { defaultView: view };
const T = (s) => ({ nodeType: 3, textContent: s });
const E = (tag, kids, attrs, extra) => Object.assign({
  nodeType: 1, tagName: tag, childNodes: kids, hidden: false, ownerDocument: doc, shadowRoot: null,
  namespaceURI: 'http://www.w3.org/1999/xhtml',
  getAttribute(k) { return attrs && k in attrs ? attrs[k] : null; },
  getBoundingClientRect() { return { x: 0, y: 0, width: 40, height: 20 }; },
}, extra || {});
// SVG-namespace elements: lowercase tagName, no `hidden`, no `innerText`.
const S = (tag, kids, attrs) => E(tag, kids, attrs, { hidden: undefined, namespaceURI: SVG_NS });
// innerText leaves out SVG text, so text conditions reach the read-tree
// fallback for it.
doc.body = E('BODY', [
  E('BUTTON', [T('Plain button')], {}, { innerText: 'Plain button' }),
  S('svg', [S('style', [T('.cls-1{fill:none;stroke:red}')]), S('title', [T('SVGTITLELEAK')]), S('path', [])],
    { role: 'button', 'aria-label': 'Close dialog' }),
  S('svg', [S('g', [S('rect', [])], { role: 'button', 'aria-label': 'Zoom in' }), S('text', [T('Q3 revenue')])]),
], {}, { innerText: 'Plain button' });
globalThis.document = doc;
let fail = 0;
"#,
        );
        let element = crate::action::element_condition_expr;
        let text = crate::action::text_condition_expr;
        js += &probe("element Plain button", &element("Plain button"), true);
        js += &probe("element svg[role=button]", &element("Close dialog"), true);
        js += &probe("element g[role=button] in svg", &element("Zoom in"), true);
        js += &probe("text svg <text> label", &text("Q3 revenue"), true);
        js += &probe("text svg <style> css", &text("cls-1"), false);
        js += &probe("text svg <title>", &text("SVGTITLELEAK"), false);
        js += "if (!fail) console.log('svg condition fixtures pass');\nprocess.exit(fail);\n";
        if let Some(out) = node_exec("svg-condition-fixtures", &js) {
            assert!(
                out.status.success(),
                "a condition misread inline SVG:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn shadow_awareness_and_condition_scripts_are_valid_js() {
        node_check("extract-basic", include_str!("js/extract_basic.js"));
        // The mutation watcher now observes shadow roots and same-origin
        // iframes; the content/outline/condition probes are shadow-piercing
        // too. A syntax slip in any of them disables that layer at runtime,
        // so guard them all at test time.
        node_check("mut-watch", crate::action::MUT_WATCH);
        node_check("content-text", &super::content::content_expr(8000));
        node_check("outline", &super::content::outline_expr());
        node_check(
            "cond-element",
            &crate::action::element_condition_expr("sign in"),
        );
        node_check("cond-text", &crate::action::text_condition_expr("sign in"));
    }

    #[test]
    fn detect_block_script_is_valid_js() {
        node_check("detect-block", super::block::DETECT_BLOCK_SCRIPT);
    }

    #[test]
    fn markdown_scripts_are_valid_js() {
        // Whole-page and scoped markdown share ONE raw script (site branches,
        // findMain, toMd); a syntax slip would break every content read.
        node_check(
            "markdown",
            &super::content::markdown_expr(8000, None).expect("markdown expr builds"),
        );
        node_check(
            "markdown-scoped",
            &super::content::markdown_expr(3000, Some(("0|generic|Aside panel|1", &[0])))
                .expect("scoped markdown expr builds"),
        );
    }

    #[test]
    fn detect_block_rules_match_fixtures() {
        // Runs the REAL detector against fixture documents (stubbed DOM):
        // the reddit wall, the reddit challenge, Cloudflare, a normal page,
        // and a long prose page that MENTIONS the wall (must not classify).
        // Turnstile: a bare widget on an empty page is a wall; the same
        // widget in a small login/contact form, or already solved, is not.
        let src =
            serde_json::to_string(super::block::DETECT_BLOCK_SCRIPT).expect("serialize detector");
        let mut js = String::from("const S = ");
        js.push_str(&src);
        js.push_str(
            r#";
const FIELD = "input:not([type=hidden]):not([type=submit]):not([type=button])";
const RESP = "input[name=cf-turnstile-response]";
const cases = [
  ["wall", {t:"", x:"You've been blocked by network security. If you think you've been blocked by mistake, file a ticket below and we'll look into it. File a ticket", s:{}}, "reddit"],
  ["wall_whoa", {t:"", x:"Whoa there, pardner! Your request has been blocked due to a network policy.", s:{}}, "reddit"],
  ["challenge", {t:"Reddit", x:"", s:{"input[name=js_challenge]":1}}, "js-challenge"],
  ["challenge_token", {t:"Reddit", x:"", s:{"input[name=jsc_token]":1}}, "js-challenge"],
  ["cloudflare", {t:"Just a moment...", x:"Verifying you are human", s:{}}, "cloudflare"],
  ["turnstile_wall", {t:"", x:"Verify you are human by completing the action below.", s:{".cf-turnstile":1}}, "cloudflare"],
  ["turnstile_in_form", {t:"Contact us", x:"Write to our support team about orders, returns and invoices. ".repeat(20), s:{".cf-turnstile":1}}, null],
  ["turnstile_wall_pending", {t:"", x:"Verify you are human by completing the action below.", s:{".cf-turnstile":1, [RESP]:{value:""}}}, "cloudflare"],
  ["turnstile_wall_solved", {t:"", x:"Verify you are human by completing the action below.", s:{".cf-turnstile":1, [RESP]:{value:"0.token"}}}, null],
  ["turnstile_login_form", {t:"Sign in", x:"Sign in to your account Email Password Remember me Forgot your password? Sign in No account? Sign up", s:{".cf-turnstile":1, [FIELD]:1}}, null],
  ["turnstile_contact_form", {t:"Contact", x:"Contact us Message Send", s:{".cf-turnstile":1, "textarea":1}}, null],
  ["challenge_platform_page", {t:"", x:"Checking your browser", s:{"script[src*=challenge-platform]":1}}, "cloudflare"],
  ["normal", {t:"GitHub", x:"Lots of ordinary content", s:{}}, null],
  ["reddit_humanity", {t:"Reddit - Prove your humanity", x:"Prove your humanity We're committed to safety and security. But not for bots.", h:"www.reddit.com", s:{".g-recaptcha":1}}, "reddit-humanity"],
  ["reddit_humanity_other_host", {t:"Reddit - Prove your humanity", x:"Prove your humanity We're committed to safety and security. But not for bots.", h:"example.com", s:{".g-recaptcha":1}}, "recaptcha"],
  ["prose_mention", {t:"Blog", x:"blocked by network security ".repeat(120), s:{}}, null]
];
let fail = 0;
for (const [name, c, want] of cases) {
  globalThis.document = {
    title: c.t,
    body: { innerText: c.x, textContent: c.x },
    querySelectorAll: () => ({ length: 10 }),
    querySelector: (sel) => (c.s[sel] ? (typeof c.s[sel] === "object" ? c.s[sel] : {}) : null)
  };
  globalThis.location = { hostname: c.h || "example.com" };
  const got = (0, eval)(S);
  if (got !== want) { fail = 1; console.log("FAIL", name, "got", got, "want", want); }
}
if (!fail) console.log("detect_block fixtures pass");
process.exit(fail);
"#,
        );
        if let Some(out) = node_exec("detect-block-fixtures", &js) {
            assert!(
                out.status.success(),
                "detect_block fixture failures:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// G01: lp()/role()/stateOf() decide which labels are addressable and
    /// what their state reads as. Runs the REAL fragments against stub
    /// elements — a regression here silently reopens the option/label
    /// addressing gap or diverges the sig universe between scripts.
    #[test]
    fn label_proxy_role_and_state_semantics() {
        let js = [
            super::JS_VIS_FN,
            super::JS_LP_FN,
            super::JS_STATE_FN,
            super::JS_ROLE_FN,
            r#"
const mk=(o)=>{const d={tagName:'DIV',ownerDocument:null,child:null,attrs:{},
 getAttribute(k){return (this.attrs&&this.attrs[k]!==undefined)?this.attrs[k]:null;},
 querySelector(s){if(this.child&&s.indexOf('input')>=0)return this.child;return null;},
 getBoundingClientRect(){return this.box||{width:10,height:10,x:0,y:0};},
 shadowRoot:null};return Object.assign(d,o);};
globalThis.getComputedStyle=(e)=>({display:(e._disp==='none')?'none':'block',visibility:'visible',opacity:'1'});
const visBoxH={width:0,height:0,x:0,y:0};
const doc={getElementById:(id)=>(id==='c1'?ctl1:(id==='c2'?ctl2:(id==='c3'?visCtl:null))) };
const ctl1=mk({tagName:'INPUT',type:'checkbox',checked:false,ownerDocument:doc,box:visBoxH,_disp:'none'});
const ctl2=mk({tagName:'INPUT',type:'radio',checked:true,ownerDocument:doc,box:visBoxH,_disp:'none'});
const visCtl=mk({tagName:'INPUT',type:'checkbox',checked:false,ownerDocument:doc});
const L1=mk({tagName:'LABEL',attrs:{'for':'c1'},ownerDocument:doc});
const L2=mk({tagName:'LABEL',attrs:{'for':'c2'},ownerDocument:doc});
const L3=mk({tagName:'LABEL',attrs:{'for':'c3'},ownerDocument:doc});
const L4=mk({tagName:'LABEL',attrs:{},ownerDocument:doc});
const L5=mk({tagName:'LABEL',attrs:{'for':'nope'},ownerDocument:doc});
let fail=0;const eq=(a,b,l)=>{if(a!==b){fail=1;console.log('FAIL',l,'got',a,'want',b);}};
eq(lp(L1)===ctl1,true,'lp hidden checkbox');
eq(lp(L3)===null,true,'lp visible control -> null');
eq(lp(L4)===null,true,'lp no control -> null');
eq(lp(L5)===null,true,'lp dangling for -> null');
eq(role(L1),'checkbox','role label proxy');
eq(role(L2),'radio','role label proxy radio');
eq(role(L3),'hidden','role ineligible label -> hidden');
eq(role(L4),'hidden','role inert label -> hidden');
eq(stateOf(L1),'checked=false','state label proxy');
eq(stateOf(ctl2),'checked=true','state checkbox input');
const opt=mk({tagName:'LI',attrs:{'role':'option','aria-selected':'true'},ownerDocument:doc});
eq(stateOf(opt),'aria-selected=true','state option selected');
const opt2=mk({tagName:'LI',attrs:{'role':'option'},ownerDocument:doc});
eq(stateOf(opt2),'selected=none','state option unset');
eq(stateOf(mk({tagName:'DIV',ownerDocument:doc})),null,'state plain div');
const ctlN=mk({tagName:'INPUT',type:'checkbox',checked:true,ownerDocument:doc,box:visBoxH,_disp:'none'});
const LN=mk({tagName:'LABEL',attrs:{},child:ctlN,ownerDocument:doc});
eq(lp(LN)===ctlN,true,'lp nested label');
eq(stateOf(LN),'checked=true','state nested label');
if(!fail)console.log('label proxy fixtures pass');
process.exit(fail);
"#,
        ]
        .concat();
        if let Some(out) = node_exec("label-proxy-fixtures", &js) {
            assert!(
                out.status.success(),
                "label proxy fixture failures:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
