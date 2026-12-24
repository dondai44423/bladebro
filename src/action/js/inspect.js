// This runs in find_by_sig's resolved frame, without focusing or mutating it.
// Chrome counts UTF-16 code units. The CLI and paging APIs use Unicode
// characters. Scan only oversize reads and keep surrogate pairs intact.
function boundedRead(value, limit) {
    if (value.length <= limit) return {value};
    let end = 0, total = 0;
    for (const ch of value) {
        if (total < limit) end += ch.length;
        total++;
    }
    return total > limit ? {value: value.slice(0, end), total} : {value};
}
if (mode === 'read') {
    const field = n.tagName === 'TEXTAREA' || n.tagName === 'INPUT';
    const value = n.type === 'password' ? '[password hidden]' :
        (field ? n.value : n.innerText || n.textContent || '');
    const read = boundedRead(String(value), 5000);
    const note = read.total ? '\n[showing 5000 of ' + read.total + ' characters]' : '';
    return {ok: true, text: read.value + note};
}
if (mode === 'inspect') {
    var control = lp(n) || n;
    var data = {tag: control.tagName.toLowerCase()};
    // Rust-side artifact offload handles normal oversized values at full
    // fidelity; cap only at a pathological 2M-char ceiling to prevent CDP OOM.
    var MAX_INSPECT_CHARS = 2000000;
    const field = ['INPUT', 'TEXTAREA', 'SELECT'].includes(control.tagName);
    const key = field ? 'value' : 'text';
    const value = field ? control.value : n.innerText || n.textContent || '';
    const read = boundedRead(String(value ?? ''), MAX_INSPECT_CHARS);
    data[key] = read.value;
    if (read.total) {
        data[key + '_truncated'] = true;
        data[key + '_total_chars'] = read.total;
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
    if (_dis(control) || _dis(n)) data.disabled = true;
    if (control.readOnly || control.getAttribute('aria-readonly') === 'true') data.readonly = true;
    if (control.required || control.getAttribute('aria-required') === 'true') data.required = true;
    data.invalid = invalidReason(control);
    if (field) {
        for (const attr of ['min', 'max', 'step', 'minlength', 'maxlength', 'pattern', 'accept']) {
            if (control.hasAttribute(attr)) data[attr] = control.getAttribute(attr);
        }
        if (control.multiple) data.multiple = true;
    }
    for (var attr of ['aria-checked', 'aria-selected', 'aria-pressed', 'aria-expanded', 'aria-invalid']) {
        if (control.hasAttribute(attr)) data[attr] = control.getAttribute(attr);
    }
    return {ok: true, inspection: data};
}
