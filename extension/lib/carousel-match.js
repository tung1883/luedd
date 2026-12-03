export const baseName = value => String(value || "").split("?")[0].split("/").pop();

/**
 * Finds which entry of a post's media list is the hovered carousel slide.
 * `slide.slides` lists the rendered slides as { offset, video, base }, with the
 * hovered one at offset 0. Returns an index into `items`, or -1.
 */
export function findSlide(items, slide) {
  const rendered = slide?.slides || [];
  const hovered = rendered.find(s => s.offset === 0);
  if (!hovered || !items?.length) return -1;

  const names = items.map(item => [baseName(item.media_url), baseName(item.thumb_url)].filter(Boolean));
  const fits = index => index >= 0 && index < items.length && Boolean(items[index].is_video) === Boolean(hovered.video);

  // the hovered slide first, then neighbours from the nearest outwards
  const ordered = [...rendered].sort((a, b) => Math.abs(a.offset) - Math.abs(b.offset));
  for (const entry of ordered) {
    if (!entry.base) continue;
    const found = names.findIndex(list => list.includes(entry.base));
    if (found >= 0 && fits(found - entry.offset)) return found - entry.offset;
  }

  if (hovered.video) {
    const videos = items.map((item, i) => (item.is_video ? i : -1)).filter(i => i >= 0);
    if (videos.length === 1) return videos[0];
  }
  return -1;
}
