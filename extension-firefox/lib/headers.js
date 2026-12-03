/** webRequest header array -> { name: [values] }, keeping the first spelling of each name. */
export function toHeaderMap(headers) {
  const map = {};
  const spelling = new Map();
  for (const header of headers || []) {
    if (!header || !header.name || typeof header.value !== "string") continue;
    const lower = header.name.toLowerCase();
    if (!spelling.has(lower)) {
      spelling.set(lower, header.name);
      map[header.name] = [];
    }
    map[spelling.get(lower)].push(header.value);
  }
  return map;
}

export function headerValue(map, name) {
  const lower = name.toLowerCase();
  for (const key in map || {}) {
    if (key.toLowerCase() === lower) return map[key][0] ?? null;
  }
  return null;
}

export function withHeader(map, name, value) {
  const lower = name.toLowerCase();
  const copy = {};
  for (const key in map || {}) {
    if (key.toLowerCase() !== lower) copy[key] = map[key];
  }
  copy[name] = [value];
  return copy;
}

export function mimeOf(map) {
  return String(headerValue(map, "content-type") || "").split(";")[0].trim().toLowerCase();
}

/** Full size of the resource when the response says so, otherwise null. */
export function resourceLength(map, status) {
  if (status === 206) {
    const total = /\/\s*(\d+)\s*$/.exec(headerValue(map, "content-range") || "");
    return total ? Number(total[1]) : null;
  }
  const raw = headerValue(map, "content-length");
  return raw !== null && /^\s*\d+\s*$/.test(raw) ? Number(raw) : null;
}

export function dispositionFileName(value) {
  if (!value) return "";
  const extended = /filename\*\s*=\s*[\w-]*'[^']*'([^;]+)/i.exec(value);
  if (extended) {
    try {
      return decodeURIComponent(extended[1].trim());
    } catch {
      return extended[1].trim();
    }
  }
  const plain = /filename\s*=\s*(?:"([^"]*)"|([^;]+))/i.exec(value);
  return plain ? (plain[1] ?? plain[2]).trim() : "";
}
