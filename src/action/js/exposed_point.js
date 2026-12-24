// A wrapped link can have empty space at its bounding-box center. A sticky
// panel can also leave just part of a control visible. Search actual client
// fragments, never click to probe. Coordinates are local to the target frame.
function exposedPoint(target) {
    if (!target.getClientRects) return null;
    const rects = target.getClientRects();
    const reachable = (x, y) => {
        const hit = _deepHit(doc, x, y);
        if (!_cmpAnc(target, hit)) return false;
        // A separate interactive child is not a spare piece of its parent.
        for (let el = hit; el && el !== target; el = el.parentElement || el.getRootNode().host) {
            if (_lnb(el) || el.matches('[role=button],[role=link],[onclick]')) return false;
        }
        return !frameCover(x, y);
    };
    for (let i = 0; i < Math.min(rects.length, 8); i++) {
        const r = rects[i];
        const left = Math.max(0, r.left, -ox), top = Math.max(0, r.top, -oy);
        const w = Math.min(r.right, win.innerWidth, window.innerWidth - ox) - left;
        const h = Math.min(r.bottom, win.innerHeight, window.innerHeight - oy) - top;
        if (w <= 0 || h <= 0) continue;
        const dx = Math.min(1, w / 10), dy = Math.min(1, h / 10);
        for (const [u, v] of [[.5,.5],[.2,.5],[.8,.5],[.5,.2],[.5,.8],
                              [.2,.2],[.8,.2],[.2,.8],[.8,.8]]) {
            const x = left + w * u, y = top + h * v;
            // Include a margin around the landing point. The bounded mouse
            // path stays inside the middle half of this box.
            if (reachable(x, y) && reachable(x-dx, y-dy) && reachable(x+dx, y-dy) &&
                reachable(x-dx, y+dy) && reachable(x+dx, y+dy)) {
                return [x + ox - dx, y + oy - dy, dx*2, dy*2];
            }
        }
    }
    return null;
}

// A child document cannot see a panel covering its iframe in the parent.
function frameCover(x, y) {
    for (let i = 0; i < _frs.length; ++i) {
        const f = _frs[i], [left, top] = _origins[i];
        const hit = _deepHit(f.ownerDocument, x + ox - left, y + oy - top);
        if (hit !== f) return hit || f;
    }
    return null;
}

const cover = frameCover(_lcbx - ox, _lcby - oy);
if (cover) {
    _lfc = cover;
    _ltopOk = false;
}
if (!_ltopOk) {
    const fragment = exposedPoint(_lred ? _lbest : n);
    if (fragment) {
        _lClick = fragment;
        _ltopOk = true;
    }
}
