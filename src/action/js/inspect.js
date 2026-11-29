// This runs in find_by_sig's resolved frame, without focusing or mutating it.
if (mode === 'inspect') {
    var control = lp(n) || n;
    var data = {tag: control.tagName.toLowerCase()};
    // Rust-side artifact offload handles normal oversized values at full
    // fidelity; cap only at a pathological 2M-char ceiling to prevent CDP OOM.
    var MAX_INSPECT_CHARS = 2000000;
    if (control.tagName === 'INPUT' || control.tagName === 'TEXTAREA' || control.tagName === 'SELECT') {
        var v = String(control.value == null ? '' : control.value);
        data.value = v.length > MAX_INSPECT_CHARS ? v.slice(0, MAX_INSPECT_CHARS) : v;
        if (v.length > MAX_INSPECT_CHARS) { data.value_truncated = true; data.value_total_chars = v.length; }
    } else {
        var t = String(n.innerText || n.textContent || '');
        data.text = t.length > MAX_INSPECT_CHARS ? t.slice(0, MAX_INSPECT_CHARS) : t;
        if (t.length > MAX_INSPECT_CHARS) { data.text_truncated = true; data.text_total_chars = t.length; }
    }
    if (control.tagName === 'INPUT') data.type = control.type;
    if (control.type === 'checkbox' || control.type === 'radio') {
        data.checked = control.checked;
        if (control.type === 'checkbox') data.indeterminate = control.indeterminate;
    }
    if (control.tagName === 'SELECT') {
        if (control.multiple) data.values = Array.from(control.selectedOptions, o => o.value);
        data.options = Array.from({length: Math.min(control.options.length, 80)}, (_, i) => {
            var o = control.options[i];
            var pe = o.parentElement;
            return {label: o.label, value: o.value, selected: o.selected,
                disabled: o.disabled || !!(pe && pe.tagName === 'OPTGROUP' && pe.disabled)};
        });
        data.options_total = control.options.length;
        if (data.options_total > 80) data.options_truncated = true;
    }
    var isDis = !!control.disabled;
    if (!isDis) { try { isDis = !!(control.matches && control.matches(':disabled')); } catch (_e) {} }
    if (isDis) data.disabled = true;
    if (control.readOnly) data.readonly = true;
    if (control.required) data.required = true;
    for (var attr of ['aria-checked', 'aria-selected', 'aria-pressed', 'aria-expanded', 'aria-invalid']) {
        if (control.hasAttribute(attr)) data[attr] = control.getAttribute(attr);
    }
    return {ok: true, inspection: data};
}
