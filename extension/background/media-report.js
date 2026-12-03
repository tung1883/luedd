import { dispositionFileName, headerValue, mimeOf } from "../lib/headers.js";
import { barKind } from "../lib/media-kind.js";
import { fileNameOf, urlHostInList } from "../lib/urls.js";
import { config, isActive } from "./app-state.js";
import { cookieHeader, getTab, userAgent } from "./browser-api.js";
import { addDetection } from "./detection-list.js";
import { rememberMedia } from "./tab-media.js";

/** Turns one interesting response into a list entry and a per-tab entry. */
export async function reportMedia({ url, method, tabId, storeId, requestHeaders, responseHeaders }) {
  const tab = await getTab(tabId);
  const cookie = await cookieHeader(url, storeId);
  if (!isActive()) return;

  const body = {
    url,
    file: tab?.title || null,
    requestHeaders,
    responseHeaders,
    cookie,
    method,
    userAgent: userAgent(),
    tabUrl: tab?.url || null,
    tabId: tab ? String(tab.id) : null,
  };

  if (tab) {
    const attached = dispositionFileName(headerValue(responseHeaders, "content-disposition"));
    rememberMedia(tab.id, {
      url,
      name: attached || fileNameOf(url) || tab.title || url,
      kind: barKind(url, mimeOf(responseHeaders)),
      body,
    });
  }
  // on page hosts the page itself is offered instead of its individual requests
  if (tab && urlHostInList(tab.url, config().pageHosts)) return;
  addDetection(body);
}
