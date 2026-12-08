import { normalizePageUrl } from "../lib/page-address.js";
import { post } from "./app-link.js";
import { appIdFor } from "./app-lookup.js";
import { isActive } from "./app-state.js";
import { queueSlide } from "./ig-requests.js";
import { isPageHostUrl } from "./page-offers.js";
import { qualitiesOf, queueById } from "./queueing.js";
import { mediaOfTab } from "./tab-media.js";

function query(_message, sender) {
  const tab = sender.tab;
  if (!isActive() || !tab) return { items: [], enabled: isActive() };
  const items = mediaOfTab(tab.id).map(({ url, name, kind }) => ({ url, name, kind }));
  if (tab.url && isPageHostUrl(tab.url)) {
    const url = normalizePageUrl(tab.url);
    items.unshift({ url, name: tab.title || url, kind: "video", page: true });
  }
  return { items, enabled: true };
}

async function download(message, sender) {
  if (message.slide) return { ok: await queueSlide(message.url, message.slide) };
  const id = await appIdFor(message.url, sender.tab);
  return { ok: id ? await queueById(id, message.quality) : false };
}

async function probe(message, sender) {
  const id = await appIdFor(message.url, sender.tab);
  return id ? qualitiesOf(id) : { variants: [] };
}

async function focusApp() {
  const { ok } = await post("/focus-main", undefined, { method: "GET" });
  return { ok };
}

export const barHandlers = {
  "focus-app": focusApp,
  "bar-query": query,
  "bar-download": download,
  "bar-probe": probe,
};
