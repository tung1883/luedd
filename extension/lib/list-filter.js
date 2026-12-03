import { listType } from "./media-kind.js";

export const TYPE_CHOICES = [
  ["all", "All types"],
  ["video", "Video and streams"],
  ["image", "Images"],
  ["audio", "Audio"],
  ["hls", "HLS"],
  ["dash", "DASH"],
  ["document", "Documents"],
];

const words = text => String(text || "").toLowerCase().split(/[\s,]+/).filter(Boolean);

const searchText = item => [item.text, item.info, item.url, item.pageUrl].filter(Boolean).join("\n").toLowerCase();

function typeMatches(item, wanted) {
  if (!wanted || wanted === "all") return true;
  const type = listType(item);
  if (wanted === "video") return type === "video" || type === "hls" || type === "dash";
  return type === wanted;
}

/** Search needs every word; any hide word removes the entry. */
export function filterList(items, { query = "", type = "all", hide = "" } = {}) {
  const required = words(query);
  const banned = words(hide);
  const shown = items.filter(item => {
    if (!typeMatches(item, type)) return false;
    const text = searchText(item);
    return required.every(w => text.includes(w)) && !banned.some(w => text.includes(w));
  });
  return { shown, hidden: items.length - shown.length };
}
