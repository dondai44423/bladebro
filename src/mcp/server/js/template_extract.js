// Rendered template reads. Search the document and open shadow roots in
// model order, then same-origin frames. Reuse that inventory across lists.
(()=>{
const NODE_BUDGET = 20000, FRAME_BUDGET = 48;
const st = {n:0, f:0, cross:0, hit:false, frames:false, om:0, limited:false};
const roots = [];
function scan(root, into, frames) {
  into.push(root);
  const all = root.querySelectorAll('*');
  for (let i = 0; i < all.length; i++) {
    if (st.n >= NODE_BUDGET) { st.hit = true; return; }
    st.n++;
    const node = all[i];
    if (frames && node.tagName === 'IFRAME') frames.push(node);
    if (node.shadowRoot) scan(node.shadowRoot, into, frames);
    if (st.hit) return;
  }
}
function collect(doc) {
  const frames = [];
  scan(doc, roots, frames);
  for (const frame of frames) {
    if (st.f >= FRAME_BUDGET) { st.frames = true; break; }
    const child = frame.contentDocument;
    if (!child) { st.cross++; continue; }
    st.f++;
    collect(child);
    if (st.hit) break;
  }
}
collect(document);
function containers(selector, limit) {
  const out = [];
  for (const root of roots) {
    const matches = root.querySelectorAll(selector);
    for (let i = 0; i < matches.length; i++) {
      if (out.length >= limit) { st.limited = true; return out; }
      out.push(matches[i]);
    }
  }
  return out;
}
function rendered(node) {
  for (let el = node; el;) {
    const win = el.ownerDocument.defaultView;
    const style = win.getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden' ||
        style.visibility === 'collapse' || style.opacity === '0' || el.hidden) return false;
    // A hidden iframe can have a laid-out child document with visible styles.
    el = el === el.ownerDocument.documentElement
      ? win.frameElement
      : el.parentElement || el.getRootNode().host;
  }
  return true;
}
const subtrees = new WeakMap();
function field(container, selector) {
  // Check the light DOM first. Do not traverse it on every missing field.
  const el = container.querySelector(selector);
  if (el) return el;
  let sub = subtrees.get(container);
  if (!sub) {
    sub = [];
    subtrees.set(container, sub);
    if (!st.hit && container.shadowRoot) scan(container.shadowRoot, sub, null);
    if (!st.hit) {
      const roots = [];
      scan(container, roots, null);
      sub.push(...roots.slice(1));
    }
  }
  for (const root of sub) {
    const hit = root.querySelector(selector);
    if (hit) return hit;
  }
  return null;
}
function read(c, sel, raw) {
  const attr = sel.match(/^(.*)@([\w:-]+)$/);
  const selector = attr ? attr[1] : sel;
  const el = selector ? field(c, selector) : c;
  if (!el) return {v:null};
  if (attr) return {v:el.getAttribute(attr[2])};
  if (raw) return {v:String(el.textContent || '').trim()};
  if (!rendered(el)) return {om:true};
  return {v:String(el.innerText ?? '').trim()};
}
function meta() {
  const m = {cross:st.cross, budget:st.hit, omitted:st.om};
  if (st.frames) m.frame_limit = FRAME_BUDGET;
  if (st.limited) m.item_limit = __LIMIT__;
  if (st.hit || st.frames || st.limited || st.cross || st.om) m.complete = false;
  return m;
}
return {__LISTS__};
})()
