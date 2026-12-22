// Capture needs both controls and frames in the same root order. Collect
// both in one shadow walk. No roots are cached between live reads.
function deepAll(root, sel, frames) {
  const out = [];
  const visit = c => {
    const matches = c.querySelectorAll(sel);
    for (let i = 0; i < matches.length; i++) out.push(matches[i]);
    if (frames) {
      const nested = c.querySelectorAll('iframe');
      for (let i = 0; i < nested.length; i++) frames.push(nested[i]);
    }
    const all = c.querySelectorAll('*');
    for (let i = 0; i < all.length; i++) {
      const s = all[i].shadowRoot;
      if (s) visit(s);
    }
  };
  visit(root);
  return out;
}
