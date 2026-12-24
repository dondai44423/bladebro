(function(kind, limit, invalidReason) {
  // The same bounded light/shadow/frame tree agents can interact with. Keep
  // the array contract; never interpolate IDs into CSS label selectors.
  const out = [], stack = [document], seen = new WeakSet();
  let nodes = 0, roots = 0, bounded = false, total = 0, clipped = false;
  function clip(s, max) {
    if (s.length <= max) return s;
    let end = 0, count = 0;
    for (const ch of s) {
      if (count++ === max) { clipped = true; break; }
      end += ch.length;
    }
    return s.slice(0, end);
  }
  // Form controls named "action", "method" or "elements" shadow even
  // the own properties on their form. Read the native IDL attributes.
  function formProperty(form, name) {
    return Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, name).get.call(form);
  }
  function label(e) {
    if (e.labels && e.labels.length) return clip(e.labels[0].textContent.trim(), 60);
    const aria = e.getAttribute('aria-label');
    if (aria) return clip(aria.trim(), 60);
    const ids = (e.getAttribute('aria-labelledby') || '').trim().split(/\s+/);
    const root = e.getRootNode();
    const names = ids.map(id => root.getElementById && root.getElementById(id)).filter(Boolean).map(n => n.textContent.trim());
    if (names.length) return clip(names.join(' '), 60);
    if (e.placeholder) return clip(e.placeholder.trim(), 60);
    const wrap = e.closest('label');
    return wrap ? clip(wrap.textContent.trim(), 60) : '';
  }
  while (stack.length && nodes++ < 20000) {
    const n = stack.pop();
    if (!n || seen.has(n)) continue;
    seen.add(n);
    if (n.nodeType === 1) {
      if (kind === 'links' && (n.tagName === 'A' || n.tagName === 'a') && n.hasAttribute('href')) {
        let href = n.href;
        if (typeof href !== 'string') {
          href = n.getAttribute('href');
          try { href = new URL(href, n.baseURI).href; } catch (_) {} // Keep an unresolved relative href.
        }
        if (href || (n.textContent || '').trim()) {
          if (total++ < limit) out.push({text:clip((n.textContent || '').trim(), 80), href});
        }
      }
      if (kind === 'forms' && n.tagName === 'FORM' && total++ < limit) {
        const fields = [];
        const controls = formProperty(n, 'elements');
        for (let i = 0; i < Math.min(controls.length, 1000); i++) {
          const e = controls[i];
          if (e.tagName === 'FIELDSET' || e.tagName === 'BUTTON') continue;
          const field = {tag: e.tagName.toLowerCase(), type: e.type || null, name: e.name || '', label: label(e)};
          if (e.required || e.getAttribute('aria-required') === 'true') field.required = true;
          if (e.matches(':disabled') || e.getAttribute('aria-disabled') === 'true') field.disabled = true;
          if (e.readOnly || e.getAttribute('aria-readonly') === 'true') field.readonly = true;
          field.invalid = invalidReason(e);
          fields.push(field);
        }
        if (controls.length > 1000) bounded = true;
        out.push({action:formProperty(n, 'action'), method:formProperty(n, 'method'), fields});
      }
      if (n.tagName === 'IFRAME' && roots < 400) {
        try { if (n.contentDocument) { stack.push(n.contentDocument); roots++; } } catch (_) {}
      }
      if ((n.tagName === 'IFRAME' || n.shadowRoot) && roots >= 400) bounded = true;
      if (n.shadowRoot && roots < 400) { stack.push(n.shadowRoot); roots++; }
    }
    const children = n.childNodes;
    const count = Math.min(children.length, Math.max(0, 20000 - nodes - stack.length));
    if (count < children.length) bounded = true;
    for (let i = count - 1; i >= 0; i--) stack.push(children[i]);
  }
  const data = out, notes = [];
  if (data.length < total) notes.push('showing '+data.length+' of '+total+' '+kind+'; increase limit to read more');
  if (clipped) notes.push(kind==='links'?'link text clipped at 80 characters':'field labels clipped at 60 characters');
  if (bounded || stack.length) notes.push('partial scan: bounded to 20000 nodes, 400 shadow/frame roots and 1000 controls per form; scope a smaller page or use custom eval for the remainder');
  return JSON.stringify(notes.length ? {data, note: notes.join('; ')} : data);
})
