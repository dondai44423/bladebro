// Preserve blank option slots so the selected marker cannot move to the
// next option. Reserve the last slot for a selection beyond the preview.
function selectOptions(n) {
  const total = n.options.length;
  const items = Array.prototype.slice.call(n.options, 0, 80);
  let sel = n.selectedIndex;
  if (sel >= items.length && sel < total) {
    items[items.length - 1] = n.options[sel];
    sel = items.length - 1;
  }
  return {sel, total, items: items.map(o => [
    (o.label || o.text || '').trim().replace(/\s+/g, ' ').replace(/\|/g, '¦').slice(0, 60),
    (o.value || '').replace(/\|/g, '¦').slice(0, 40)
  ])};
}
