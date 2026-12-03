import { BoundedMap } from "../lib/bounded.js";
import { TAB_MEDIA_LIMIT } from "../lib/defaults.js";
import { tellTab } from "./browser-api.js";
import { changed, keep } from "./session-store.js";

// Recent media per tab, for the on-page button.
const tabs = new BoundedMap(60);
const notices = new Map();
const navigations = new Map(); // tabId -> time the pending navigation began

function touched(tabId) {
  changed("tabMedia");
  if (notices.has(tabId)) return;
  notices.set(tabId, setTimeout(() => {
    notices.delete(tabId);
    tellTab(tabId, { type: "bar-changed" });
  }, 300));
}

/** Newest first. */
export const mediaOfTab = tabId => tabs.get(tabId) || [];

export function findTabMedia(tabId, url) {
  return mediaOfTab(tabId).find(entry => entry.url === url) ?? null;
}

export function rememberMedia(tabId, entry) {
  const list = mediaOfTab(tabId);
  if (list.some(e => e.url === entry.url)) return;
  tabs.set(tabId, [{ ...entry, at: Date.now() }, ...list].slice(0, TAB_MEDIA_LIMIT));
  touched(tabId);
}

export function navigationStarted(tabId) {
  navigations.set(tabId, Date.now());
}

/** Drops what the previous document loaded; media of the new one is kept. */
export function navigationCommitted(tabId, committedAt) {
  const since = navigations.get(tabId) ?? committedAt;
  navigations.delete(tabId);
  const list = mediaOfTab(tabId);
  const kept = list.filter(entry => entry.at >= since);
  if (kept.length === list.length) return;
  tabs.set(tabId, kept);
  touched(tabId);
}

export function forgetTab(tabId) {
  navigations.delete(tabId);
  if (tabs.delete(tabId)) changed("tabMedia");
}

keep("tabMedia", {
  dump: () => tabs.entries(),
  load: saved => tabs.load(saved),
});
