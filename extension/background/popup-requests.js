import { BoundedMap } from "../lib/bounded.js";
import { post, postEmpty } from "./app-link.js";
import { appIdFor } from "./app-lookup.js";
import { isAppEnabled, isConnected, isUserEnabled, setUserEnabled } from "./app-state.js";
import { findAppItem, forgetAll, hasAppId, listItems, takeReply } from "./detection-list.js";
import { qualitiesOf, queueById } from "./queueing.js";
import { syncNow } from "./sync-cycle.js";

const previews = new BoundedMap(100);

/** The popup may hold a local id, or one from before the app restarted. */
async function resolveId({ vid, url }) {
  if (hasAppId(vid) && (!url || findAppItem(url)?.id === vid)) return vid;
  return appIdFor(url);
}

async function stat() {
  await syncNow();
  return { enabled: isUserEnabled(), appEnabled: isAppEnabled(), connected: isConnected(), list: listItems() };
}

async function add(message) {
  const id = await resolveId(message);
  const success = id ? await queueById(id, message.quality) : false;
  return { success, connected: isConnected() };
}

async function probe(message) {
  const id = await resolveId(message);
  return { variants: id ? await qualitiesOf(id) : [] };
}

async function preview(message) {
  const cached = previews.get(message.url);
  if (cached) return cached;
  const id = await resolveId(message);
  if (!id) return { previewDataUrl: null };
  const { data } = await post("/preview", { vid: id });
  takeReply(data);
  const result = { previewDataUrl: data?.previewDataUrl || null, previewKind: data?.previewKind || null };
  if (result.previewDataUrl && message.url) previews.set(message.url, result);
  return result;
}

async function clear() {
  const { ok, data } = await postEmpty("/clear");
  // clearing also works while the app is away: the local entries go either way
  forgetAll();
  previews.clear();
  if (ok) takeReply(data);
}

export const popupHandlers = {
  stat,
  cmd: message => setUserEnabled(message.enabled === true),
  vid: add,
  "probe-quality": probe,
  preview,
  clear,
};
