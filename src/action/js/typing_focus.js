// Used with a temporary CDP handle. Null means a framework replaced the
// element. False means focus moved and remaining input must stop.
function typingFocus() {
    if (!this.isConnected) return null;
    if (this.matches(':disabled') || this.readOnly ||
        this.getAttribute('aria-disabled') === 'true' ||
        this.getAttribute('aria-readonly') === 'true') return false;
    for (let node = this; node;) {
        const root = node.getRootNode();
        if (root.activeElement !== node) return false;
        node = root.host || root.defaultView?.frameElement;
    }
    return true;
}
