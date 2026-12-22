// Run the same resolver after settle, without dispatching another selection.
if (n.tagName !== 'SELECT') {
    const input = tgt.tagName === 'INPUT' || tgt.tagName === 'TEXTAREA';
    return {ok: false, reason: input ? 'text combobox' : 'not a native select'};
}
if (mode === 'select' && _dis(n)) return {ok: false, reason: 'select disabled'};
const options = Array.from(n.options);
const lower = text.toLowerCase();
const match = options.find(o => o.value === text) ||
    options.find(o => o.label.trim() === text) ||
    options.find(o => o.text.trim() === text) ||
    options.find(o => o.label.trim().toLowerCase() === lower) ||
    options.find(o => o.text.trim().toLowerCase() === lower) ||
    options.find(o => o.value.toLowerCase() === lower);
if (mode === 'select') {
    if (!match || _dis(match)) {
        const choices = match ? options.filter(o => !_dis(o)) : options;
        const tokens = choices.slice(0, 80).map(o => {
            const t = (o.label || o.text || '').trim().replace(/\s+/g, ' ').replaceAll('|', '¦');
            const v = o.value.trim().replaceAll('|', '¦');
            if (t && v && t !== v) return t + '=' + v;
            return t || (v ? '=' + v : '');
        }).filter(Boolean);
        return {
            ok: false, reason: match ? 'option disabled' : 'option not found in select',
            options: tokens, ototal: choices.length
        };
    }
    n.selectedIndex = match.index;
    n.dispatchEvent(new (win.Event || Event)('input', {bubbles: true, composed: true}));
    n.dispatchEvent(new (win.Event || Event)('change', {bubbles: true}));
}
const current = n.options[n.selectedIndex];
const shown = current ? String(current.label || current.text || '').trim() : '';
if (!match || current !== match) return {ok: false, reason: 'selection rejected', text: shown};
return {ok: true, text: shown};
