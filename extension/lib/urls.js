export function parseWebUrl(value) {
  try {
    const url = new URL(value);
    return url.protocol === "http:" || url.protocol === "https:" ? url : null;
  } catch {
    return null;
  }
}

export const isWebUrl = value => parseWebUrl(value) !== null;

/** True when `host` equals one of the entries or is a subdomain of it. */
export function hostInList(host, list) {
  const name = String(host || "").toLowerCase();
  if (!name) return false;
  return (list || []).some(entry => {
    const wanted = String(entry || "").trim().toLowerCase().replace(/^\*?\./, "");
    return wanted !== "" && (name === wanted || name.endsWith("." + wanted));
  });
}

export function urlHostInList(value, list) {
  const url = parseWebUrl(value);
  return url !== null && hostInList(url.hostname, list);
}

function safeDecode(text) {
  try {
    return decodeURIComponent(text);
  } catch {
    return text;
  }
}

/** Last path segment of an address, decoded; empty when there is none. */
export function fileNameOf(value) {
  const url = parseWebUrl(value);
  if (!url) return "";
  const parts = url.pathname.split("/").filter(Boolean);
  return parts.length ? safeDecode(parts[parts.length - 1]) : "";
}

/** Lower-case extension (no dot) of a file name or path; empty when none. */
export function extensionOf(name) {
  const match = /\.([A-Za-z0-9]{1,8})$/.exec(String(name || ""));
  return match ? match[1].toLowerCase() : "";
}

export function extensionOfUrl(value) {
  const url = parseWebUrl(value);
  return url ? extensionOf(url.pathname) : "";
}

export function normalizeExtList(list) {
  return new Set((list || []).map(item => String(item).trim().toLowerCase().replace(/^\*?\./, "")).filter(Boolean));
}

export function shortenMiddle(text, max = 64) {
  const value = String(text || "");
  if (value.length <= max) return value;
  const keep = max - 1;
  const head = Math.ceil(keep / 2);
  return value.slice(0, head) + "\u2026" + value.slice(value.length - (keep - head));
}
