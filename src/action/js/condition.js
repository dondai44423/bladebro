// A match is conclusive anywhere in the tree. Only an exhaustive walk
// establishes absence. An unparsed document has no answer yet.
function condition(kind, query) {
    const root = kind === 'selector' ? d.documentElement : d.body;
    if (!root) return undefined;
    if (kind === 'text') {
        if ((root.innerText || '').toLowerCase().includes(query)) return true;
        const parts = [];
        const complete = walkReadTree(root, node => {
            if (node.nodeType === 3) parts.push(node.textContent);
        });
        if (parts.join(' ').replace(/\s+/g, ' ').toLowerCase().includes(query.replace(/\s+/g, ' '))) {
            return true;
        }
        return complete ? false : null;
    }
    // Fast light-DOM path, also validates selector syntax.
    if (kind === 'selector') {
        for (const node of d.querySelectorAll(query)) if (vis(node)) return true;
    }
    let found = false;
    const complete = walkReadTree(root, node => {
        if (node.nodeType !== 1) return;
        if (kind === 'selector') {
            if (!node.matches(query) || !vis(node)) return;
        } else {
            if ((node.matches && !node.matches(sel)) || !vis(node)) return;
            const r = role(node);
            if (r === 'hidden' || (r !== query && !name(node, true).toLowerCase().includes(query))) return;
        }
        found = true;
        return false;
    });
    if (found) return true;
    return complete ? false : null;
}
