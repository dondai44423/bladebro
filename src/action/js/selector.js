// Parse the optional host/inner selector once. Quoted attribute values and
// spaces inside :is(...) are part of the selector, not shadow boundaries.
function shadowPair(source) {
    let depth = 0, cut = -1, quote = '';
    for (let i = 0; i < source.length; i++) {
        const ch = source[i];
        if (ch === '\\') { i++; continue; }
        if (quote) {
            if (ch === quote) quote = '';
        } else if (ch === '"' || ch === "'") quote = ch;
        else if (ch === '[' || ch === '(') depth++;
        else if (ch === ']' || ch === ')') depth--;
        else if (ch === ' ' && depth === 0) cut = i;
    }
    if (cut <= 0) return null;
    const prefix = source.slice(0, cut).trim(), last = source.slice(cut + 1).trim();
    if (!last || !/^[^\s>+~,]+$/.test(prefix)) return null;
    try {
        d.querySelector(prefix);
        d.querySelector(last);
        return {prefix, last};
    } catch (_) {
        return null;
    }
}
const pair = shadowPair(sel_user.trim());
function matchesSelector(n) {
    if (typeof n.matches !== 'function') return false;
    if (n.matches(sel_user)) return true;
    if (!pair || !n.getRootNode().host || !n.matches(pair.last)) return false;
    let parent = n.parentElement || n.getRootNode().host;
    for (let i = 0; i < 40 && parent; i++) {
        if (parent.matches(pair.prefix)) return true;
        parent = parent.parentElement || parent.getRootNode().host;
    }
    return false;
}

const visResults = [], hidResults = [];
function scan(doc, fp) {
    const frames = [], all = deepAll(doc, sel, frames);
    // A CSS match needs the same rank as capture. Only controls with the
    // same role can affect it. Do no name/layout work on unrelated nodes.
    const roles = new Set(), hits = [];
    let visible = visResults.length, hidden = hidResults.length;
    for (let i = 0; i < all.length && visible < 30; i++) {
        const n = all[i];
        if (!matchesSelector(n)) continue;
        const r = role(n);
        if (r === 'hidden') continue;
        const shown = vis(n);
        if (!shown && hidden >= 10) continue;
        if (shown) visible++;
        else hidden++;
        hits.push({i, shown});
        roles.add(r);
    }
    const fps = fp.join(','), counts = new Map();
    for (let i = 0, k = 0; i < all.length && k < hits.length; i++) {
        const n = all[i], r = role(n);
        if (!roles.has(r)) continue;
        const snm = name(n, false), key = r + '\u0000' + snm;
        const rank = (counts.get(key) || 0) + 1;
        counts.set(key, rank);
        if (i !== hits[k].i) continue;
        const shown = hits[k++].shown;
        (shown ? visResults : hidResults).push({
            sig: fps + '|' + r + '|' + snm + '|' + rank, score: 0,
            role: r, name: snm || name(n, true), frame: fp, hidden: !shown,
            reason: shown ? '' : _vrs(n), ctx: ctxOf(n)
        });
    }
    for (let i = 0; i < frames.length && visResults.length < 30; i++) {
        const fd = frames[i].contentDocument;
        if (fd && fd.body && vis(frames[i])) scan(fd, [...fp, i]);
    }
}
scan(d, []);
const results = visResults.concat(hidResults.slice(0, 30 - visResults.length));
