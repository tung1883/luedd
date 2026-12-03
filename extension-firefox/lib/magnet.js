export const isMagnet = value => /^magnet:\?/i.test(String(value || ""));

/** The app matches the scheme case-sensitively. */
export const canonicalMagnet = value => String(value).replace(/^magnet:/i, "magnet:");

/** Display name: the `dn` parameter, otherwise a shortened info hash. */
export function magnetName(value) {
  const text = String(value || "");
  const params = new URLSearchParams(text.slice(text.indexOf("?") + 1));
  const given = (params.get("dn") || "").trim();
  if (given) return given;
  for (const topic of params.getAll("xt")) {
    const match = /^urn:bt(?:ih|mh):([A-Za-z0-9]+)$/i.exec(topic.trim());
    if (match) {
      const hash = match[1];
      return "magnet " + (hash.length > 12 ? hash.slice(0, 12) + "\u2026" : hash);
    }
  }
  return "magnet link";
}
