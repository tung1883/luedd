import { parseWebUrl } from "./urls.js";

const NOISE_PARAMS = new Set([
  "img_index", "igsh", "igshid", "hl", "si", "feature", "fbclid", "ref_src", "ref_url", "source", "_r",
]);

const SITE_NAMES = new Set([
  "youtube", "instagram", "tiktok", "facebook", "twitter", "x", "reddit", "vimeo", "twitch",
  "dailymotion", "soundcloud", "bilibili",
]);

const isNoise = name => NOISE_PARAMS.has(name) || name.startsWith("utm_") || name.startsWith("__");

/** One spelling per page: no fragment, no trailing slash, no tracking or view parameters. */
export function normalizePageUrl(value) {
  const url = parseWebUrl(value);
  if (!url) return String(value || "");
  const base = url.origin + url.pathname.replace(/\/+$/, "");
  const query = url.search.slice(1).split("&")
    .filter(pair => pair !== "" && !isNoise(pair.split("=")[0].toLowerCase()))
    .join("&");
  return query ? base + "?" + query : base;
}

/** Whether an address on a page host is worth offering at all. */
export function isOfferablePage(value) {
  const url = parseWebUrl(value);
  if (!url) return false;
  if (/^\/(results|search)(\/|$)/i.test(url.pathname)) return false;
  const normalized = new URL(normalizePageUrl(value));
  return !(normalized.pathname === "/" && normalized.search === "");
}

const letters = text => text.toLowerCase().replace(/[^\p{L}\p{N}]/gu, "");

/** True for placeholder titles: too short, an address, or just the site's name. */
export function isGenericTitle(title, pageUrl) {
  const text = String(title || "").replace(/^\s*\(\d+\+?\)\s*/, "").trim();
  if (text.length < 4) return true;
  if (/^(https?:\/\/|www\.)/i.test(text)) return true;
  if (!/\s/.test(text) && /^[\w-]+(\.[\w-]+)*\.[a-z]{2,}([/?]\S*)?$/i.test(text)) return true;
  const bare = letters(text);
  if (SITE_NAMES.has(bare)) return true;
  const url = parseWebUrl(pageUrl);
  if (!url) return false;
  const host = url.hostname.replace(/^(www|m)\./, "");
  return bare === letters(host) || bare === letters(host.split(".")[0]);
}

const instagramPath = value => {
  const url = parseWebUrl(value);
  return url && /(^|\.)instagram\.com$/.test(url.hostname) ? url.pathname : null;
};

/** Shortcode of an Instagram post or reel address, or null. */
export function instagramShortcode(value) {
  const path = instagramPath(value);
  if (path === null) return null;
  const match = /^\/(?:[^/]+\/)?(?:p|reel|reels|tv)\/([A-Za-z0-9_-]+)/.exec(path);
  return match && !/^(audio|tags|locations|explore)$/.test(match[1]) ? match[1] : null;
}

/** "u:<user>" or "h:<highlight id>" for a story address, or null. All frames of a story share it. */
export function instagramStoryKey(value) {
  const path = instagramPath(value);
  if (path === null) return null;
  const highlight = /^\/stories\/highlights\/(\d+)/.exec(path);
  if (highlight) return "h:" + highlight[1];
  const user = /^\/stories\/([A-Za-z0-9._]+)/.exec(path);
  return user && user[1] !== "highlights" ? "u:" + user[1].toLowerCase() : null;
}

/** User name when the address is that account's profile (or a tab below it). */
export function instagramProfileUser(value) {
  const path = instagramPath(value);
  if (path === null) return null;
  const match = /^\/([A-Za-z0-9._]+)(?:\/(?:reels|tagged))?\/?$/.exec(path);
  if (!match) return null;
  const reserved = ["explore", "reels", "direct", "accounts", "stories", "p", "reel", "tv", "about", "legal", "web"];
  return reserved.includes(match[1].toLowerCase()) ? null : match[1];
}
