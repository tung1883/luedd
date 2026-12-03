import { normalizePageUrl } from "../lib/page-address.js";
import { isWebUrl } from "../lib/urls.js";
import { cookieHeader, sleep } from "./browser-api.js";
import { findAppItem, findWaiting, sendMedia } from "./detection-list.js";
import { offerAddress, pagesLeftList } from "./page-offers.js";
import { syncNow } from "./sync-cycle.js";
import { findTabMedia } from "./tab-media.js";

const WAIT_MS = 2000;
const STEP_MS = 300;

async function introduce(url, tab) {
  const waiting = findWaiting(url);
  if (waiting) return sendMedia(waiting.body);
  const media = tab ? findTabMedia(tab.id, url) : null;
  if (media) {
    // without a tab address the app will not discard it as page-host noise
    const cookie = (await cookieHeader(url, tab.cookieStoreId)) || media.body.cookie;
    return sendMedia({ ...media.body, cookie, tabUrl: null });
  }
  if (!tab || !isWebUrl(url)) return false;
  // anything else is a permalink picked out of a feed: register it as a page
  const page = normalizePageUrl(url);
  pagesLeftList([page]);
  return offerAddress(page, tab);
}

/** The app's id for an address, registering the address first when needed. */
export async function appIdFor(url, tab = null) {
  if (!url) return null;
  let item = findAppItem(url);
  if (item) return item.id;
  await syncNow();
  item = findAppItem(url);
  if (item) return item.id;
  if (!(await introduce(url, tab))) return null;
  const deadline = Date.now() + WAIT_MS;
  while (!(item = findAppItem(url)) && Date.now() < deadline) {
    await sleep(STEP_MS);
    await syncNow();
  }
  return item?.id ?? null;
}
