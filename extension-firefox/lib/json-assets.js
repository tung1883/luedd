import { fileNameOf, parseWebUrl } from "./urls.js";

export const JSON_BATCH = 5000;

/** Folder for a batch: the JSON file's name without its extension, else the host. */
export function jsonFolderName(url) {
  const name = fileNameOf(url).replace(/\.json$/i, "").trim();
  return name || parseWebUrl(url)?.hostname || "json";
}

/** Drops assets the app marked as duplicates and repeated addresses. */
export function queueableAssets(assets) {
  const seen = new Set();
  const out = [];
  for (const asset of assets || []) {
    if (!asset || !asset.url || asset.duplicate || seen.has(asset.url)) continue;
    seen.add(asset.url);
    const entry = { url: asset.url, name: asset.name || "", folder: asset.folder || "" };
    if (typeof asset.class === "string") entry.class = asset.class;
    out.push(entry);
  }
  return out;
}

export function inBatches(list, size = JSON_BATCH) {
  const out = [];
  for (let i = 0; i < list.length; i += size) out.push(list.slice(i, i + size));
  return out;
}
