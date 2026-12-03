import { BoundedMap } from "../lib/bounded.js";
import { instagramShortcode, isGenericTitle, isOfferablePage, normalizePageUrl } from "../lib/page-address.js";
import { urlHostInList } from "../lib/urls.js";
import { post } from "./app-link.js";
import { config, isActive } from "./app-state.js";
import { cookieHeader, getTab, queryTabs, tellTab } from "./browser-api.js";
import { takeReply } from "./detection-list.js";
import { isJobTab } from "./ig-jobs.js";
import { ready } from "./lifecycle.js";
import { guard } from "./log.js";
import { changed, keep } from "./session-store.js";

// On page hosts the page itself is what gets offered.
const SETTLE_MS = 1500;
const RETRY_MS = 2000;
const RETRIES = 8;

const offered = new BoundedMap(300); // normalized address -> { titled }
const settling = new Map(); // tabId -> timer
const retrying = new Set(); // addresses waiting for a real title
const lastTitle = new Map(); // tabId -> { url, title }

export const isPageHostUrl = url => urlHostInList(url, config().pageHosts) && isOfferablePage(url);

/** The tab's title if it really describes `url`, else null. */
function realTitle(tab, url, acceptRepeat = false) {
  const title = (tab?.title || "").trim();
  if (isGenericTitle(title, url)) return null;
  // single-page sites change the address before the title: it may still name the last page
  const previous = lastTitle.get(tab.id);
  if (!acceptRepeat && previous && previous.url !== url && previous.title === title) return null;
  return title;
}

async function send(url, title, storeId) {
  const cookie = await cookieHeader(url, storeId);
  const { ok, data } = await post("/page", { url, title, cookie });
  if (ok) takeReply(data);
  return ok;
}

async function sendTitle(tab, url, title) {
  const record = offered.get(url);
  if (!record || record.titled) return;
  record.titled = true;
  lastTitle.set(tab.id, { url, title });
  changed("pages");
  if (!(await send(url, title, tab.cookieStoreId))) record.titled = false;
}

function awaitTitle(tabId, url, attempt = 1) {
  retrying.add(url);
  setTimeout(guard("title retry", async () => {
    const tab = await getTab(tabId);
    const record = offered.get(url);
    if (!isActive() || !record || record.titled || !tab || normalizePageUrl(tab.url) !== url) {
      retrying.delete(url);
      return;
    }
    const title = realTitle(tab, url, attempt >= RETRIES);
    if (!title && attempt < RETRIES) return awaitTitle(tabId, url, attempt + 1);
    retrying.delete(url);
    if (title) await sendTitle(tab, url, title);
  }), RETRY_MS);
}

/** Registers an address as a page once; `tab` supplies cookies, title and capture target. */
export async function offerAddress(url, tab, { useTitle = false } = {}) {
  if (offered.has(url)) return true;
  const record = { titled: false };
  offered.set(url, record);
  const title = useTitle ? realTitle(tab, url) : null;
  if (title) {
    record.titled = true;
    lastTitle.set(tab.id, { url, title });
  }
  changed("pages");
  if (!(await send(url, title, tab?.cookieStoreId))) {
    offered.delete(url); // try again on the next trigger or scan
    return false;
  }
  if (tab && instagramShortcode(url)) tellTab(tab.id, { type: "ig-capture-req", url });
  if (tab && useTitle && !title) awaitTitle(tab.id, url);
  return true;
}

async function offerTab(tabId) {
  await ready;
  if (!isActive() || isJobTab(tabId)) return;
  const tab = await getTab(tabId);
  if (!tab?.url || !isPageHostUrl(tab.url)) return;
  const url = normalizePageUrl(tab.url);
  if (!offered.has(url)) {
    await offerAddress(url, tab, { useTitle: true });
  } else if (!retrying.has(url)) {
    const title = realTitle(tab, url);
    if (title) await sendTitle(tab, url, title);
  }
}

/** Waits for the page to settle; each new trigger restarts the wait. */
export function pageChanged(tabId) {
  clearTimeout(settling.get(tabId));
  settling.set(tabId, setTimeout(guard("page offer", () => {
    settling.delete(tabId);
    return offerTab(tabId);
  }), SETTLE_MS));
}

export async function titleChanged(tab) {
  await ready;
  if (!isActive() || !tab?.url) return;
  if (config().tabsWatcher.some(part => part && tab.url.includes(part))) {
    post("/tab-update", { tabUrl: tab.url, tabTitle: tab.title || "" });
  }
  if (!isPageHostUrl(tab.url) || settling.has(tab.id)) return;
  const url = normalizePageUrl(tab.url);
  const title = offered.has(url) && realTitle(tab, url);
  if (!title) return;
  retrying.delete(url);
  await sendTitle(tab, url, title);
}

export async function scanOpenTabs() {
  await ready;
  if (!isActive() || !config().pageHosts.length) return;
  for (const tab of await queryTabs()) {
    if (!tab.url || settling.has(tab.id) || isJobTab(tab.id) || !isPageHostUrl(tab.url)) continue;
    if (!offered.has(normalizePageUrl(tab.url))) pageChanged(tab.id);
  }
}

/** Addresses that left the app's list may be offered again. */
export function pagesLeftList(urls) {
  for (const url of urls) offered.delete(normalizePageUrl(url));
  changed("pages");
}

export function forgetPageTab(tabId) {
  clearTimeout(settling.get(tabId));
  settling.delete(tabId);
  lastTitle.delete(tabId);
}

keep("pages", {
  dump: () => ({ offered: offered.entries(), lastTitle: [...lastTitle] }),
  load: saved => {
    offered.load(saved.offered);
    for (const [tabId, value] of saved.lastTitle || []) lastTitle.set(tabId, value);
  },
});
