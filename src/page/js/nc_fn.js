// A long list near the bottom of the page used to rescan thousands of
// siblings for each visible ref. Index each prefix once per capture. The
// cache dies with the script, so later DOM reorders get a new fingerprint.
const siblingIndexes = new WeakMap();
function siblingIndex(parent, child) {
  const children = parent.children;
  if (children.length < 32) return Array.prototype.indexOf.call(children, child);
  let indexes = siblingIndexes.get(parent);
  if (!indexes) {
    indexes = new Map();
    siblingIndexes.set(parent, indexes);
  }
  if (indexes.has(child)) return indexes.get(child);
  for (let i = indexes.size; i < children.length; i++) {
    const node = children[i];
    indexes.set(node, i);
    if (node === child) return i;
  }
  return -1;
}
function nc(n) {
  const chain = [];
  let cur = n;
  for (let depth = 0; depth < 10 && cur; depth++) {
    chain.push(cur.tagName ? cur.tagName.toLowerCase() : 'unk');
    const parent = cur.parentElement || (cur.getRootNode && cur.getRootNode().host);
    if (!parent) break;
    chain.push(cur.parentElement ? siblingIndex(parent, cur) : 0);
    cur = parent;
  }
  return chain.join('>');
}
