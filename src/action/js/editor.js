// Editor actions share this lookup inside find_sig_expr. A frame keeps its
// last activeElement when the outer page takes focus back. Check the chain.
function _focused(host) {
    return !!host && _deepAct(doc) === host &&
        _frs.every(f => _deepAct(f.ownerDocument) === f);
}
function _readonly(e) {
    return !!(e && (e.readOnly || e.getAttribute('aria-readonly') === 'true'));
}
function _editorInfo(host, target, missing) {
    const kind = _ced(host) ? 'ce' : host.tagName.toLowerCase();
    const field = kind === 'input' || kind === 'textarea';
    return {
        ok: true, text: _read(host), hostKind: kind,
        type: field ? host.type : null,
        hostIsTgt: host === target, tgtMissing: missing, sel: _selLen(host),
        focused: _focused(host), away: _away(host, target),
        disabled: _dis(target) || _dis(host),
        readonly: _readonly(target) || _readonly(host),
        maxLength: field && /^(text|search|tel|url|email|password|textarea)$/.test(host.type)
            ? host.maxLength : null
    };
}
function _canEdit(host, target) {
    return _isd(host) && _focused(host) && !_dis(target) && !_dis(host) &&
        !_readonly(target) && !_readonly(host);
}
function _typingHost(host, target) {
    if (!_canEdit(host, target)) return null;
    // Append must not replace the current selection or a saved caret.
    if (text === 'append') {
        if (_ced(host)) {
            const selection = host.getRootNode().getSelection?.() || doc.getSelection();
            const range = doc.createRange();
            range.selectNodeContents(host);
            range.collapse(false);
            selection.removeAllRanges();
            selection.addRange(range);
        } else if (host.selectionStart != null) {
            host.setSelectionRange(host.value.length, host.value.length);
        } else if (host.value) {
            // Email/number inputs do not expose selectionStart.
            host.select();
            win.getSelection().collapseToEnd();
        }
    }
    return _canEdit(host, target) ? host : null;
}

// On a fresh, visible tab Chrome can postpone the real focus event
// until the first input. Resolve that event before choosing an editor.
if ((mode === 'prepare' || mode === 'focus') && d.hasFocus && !d.hasFocus())
    return {ok: false, reason: 'pending document focus'};
if (!vis(n)) {
    if (mode === 'state') return {ok: true, state: stateOf(n)};
    const host = _hiddenHost(n);
    if (!host) return {ok: false, reason: 'element hidden'};
    if (mode === 'guard') return _typingHost(host, n);
    if (mode === 'prepare' || mode === 'focus') {
        host.scrollIntoView({block: 'center', behavior: 'instant'});
        host.focus();
    }
    if (mode === 'check' || mode === 'prepare' || mode === 'focus')
        return _editorInfo(host, n, !n.isConnected);
    return {ok: false, reason: 'element hidden'};
}
if (mode === 'prepare') {
    tgt.scrollIntoView({block: 'center', behavior: 'instant'});
    tgt.focus();
    const host = _hostOf(tgt);
    if (host !== tgt && host !== _deepAct(doc)) host.focus();
    return _editorInfo(host, tgt, !tgt.isConnected);
}
if (mode === 'focus') {
    let control = tgt;
    if (tgt.tabIndex < 0)
        control = tgt.querySelector('[tabindex],button,a[href],input,select,textarea') || tgt;
    control.focus();
    const host = _hostOf(tgt);
    return {
        ok: true, focused: _focused(control), disabled: _dis(tgt) || _dis(control),
        readonly: _readonly(tgt) || _readonly(host), away: _away(host, tgt)
    };
}
if (mode === 'check') return _editorInfo(_hostOf(tgt), tgt, !tgt.isConnected);
if (mode === 'guard') return _typingHost(_hostOf(tgt), tgt);

if (mode === 'clear' || mode === 'selhost' || mode === 'type') {
    const host = _hostOf(tgt);
    if (!_canEdit(host, tgt)) return {ok: false, reason: 'editor lost focus or is locked'};
    if (mode === 'selhost') {
        if (host.selectionStart != null) {
            host.setSelectionRange(0, host.value.length);
        } else if (_ced(host)) {
            const selection = host.getRootNode().getSelection?.() || doc.getSelection();
            const range = doc.createRange();
            range.selectNodeContents(host);
            selection.removeAllRanges();
            selection.addRange(range);
        }
        return {ok: true, sel: _selLen(host), focused: _focused(host)};
    }
    if (_ced(host)) {
        if (mode !== 'clear') return {ok: false, reason: 'not a native input'};
        _clr(host);
    } else {
        let expected;
        const value = mode === 'clear' ? '' : text;
        // A malformed native value can erase the existing date or turn a
        // color black. Let this browser validate a detached copy first.
        if (mode === 'type' && /^(date|datetime-local|time|month|week|range|color)$/.test(host.type)) {
            const probe = host.cloneNode(false);
            probe.value = value;
            expected = probe.value;
            if ((value && !probe.value) ||
                (host.type === 'range' && (!/^-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(value) ||
                    !Number.isFinite(Number(value)))) ||
                (host.type === 'color' && !/^#[a-f0-9]{6}$/i.test(value)))
                return {ok: false, reason: 'invalid ' + host.type + ' value; field unchanged'};
        }
        const proto = host.tagName === 'TEXTAREA'
            ? win.HTMLTextAreaElement.prototype : win.HTMLInputElement.prototype;
        Object.getOwnPropertyDescriptor(proto, 'value').set.call(host, value);
        host.dispatchEvent(new win.Event('input', {bubbles: true, composed: true}));
        host.dispatchEvent(new win.Event('change', {bubbles: true}));
        if (expected != null && host.value !== expected)
            return {ok: false, reason: 'page rejected the value'};
    }
    return {ok: true, text: _read(host)};
}
