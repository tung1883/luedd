import { BoundedMap } from "../lib/bounded.js";
import { LIST_LIMIT, RESEND_PER_SYNC, UNCONFIRMED_LIMIT } from "../lib/defaults.js";
import { mimeOf } from "../lib/headers.js";
import { detailedType } from "../lib/media-kind.js";
import { normalizePageUrl } from "../lib/page-address.js";
import { fileNameOf, isWebUrl } from "../lib/urls.js";
import { post } from "./app-link.js";
import { setAppEnabled } from "./app-state.js";
import { changed, keep } from "./session-store.js";

// What the popup lists: the app's own list, plus local entries it has not answered for.
let appItems = [];
let waiting = []; // { item, body }
let nextLocalId = 1;
const known = new BoundedMap(1000);
const inFlight = new Map(); // address -> promise of the running send

const listeners = new Set();
const departureListeners = new Set();
export const onListChange = listener => listeners.add(listener);
export const onDeparture = listener => departureListeners.add(listener);

function announce() {
  changed("detections");
  for (const listener of listeners) listener();
}

function departed(urls) {
  if (!urls.length) return;
  for (const listener of departureListeners) listener(urls);
}

export function listItems() {
  const inApp = new Set(appItems.map(item => item.url));
  const local = waiting.map(entry => entry.item).filter(item => !inApp.has(item.url));
  return [...appItems, ...local].slice(-LIST_LIMIT);
}

export function findAppItem(url) {
  const exact = appItems.find(item => item.url === url);
  if (exact || !isWebUrl(url)) return exact ?? null;
  const wanted = normalizePageUrl(url);
  return appItems.find(item => isWebUrl(item.url) && normalizePageUrl(item.url) === wanted) ?? null;
}

export const hasAppId = id => appItems.some(item => item.id === id);

export const findWaiting = url => waiting.find(entry => entry.item.url === url) ?? null;

/** Takes the list (and on/off flag) from any reply shaped like a sync answer. */
export function takeReply(reply) {
  if (!reply || !Array.isArray(reply.videoList)) return false;
  if (typeof reply.enabled === "boolean") setAppEnabled(reply.enabled);
  const next = reply.videoList;
  if (JSON.stringify(next) === JSON.stringify(appItems)) return true;
  const present = new Set(next.map(item => item.url));
  const gone = appItems.map(item => item.url).filter(url => !present.has(url));
  appItems = next;
  waiting = waiting.filter(entry => !present.has(entry.item.url));
  for (const url of gone) known.delete(url);
  departed(gone);
  announce();
  return true;
}

async function deliver(body) {
  const { ok, data } = await post("/media", body);
  if (!ok || !Array.isArray(data?.videoList)) return false;
  waiting = waiting.filter(entry => entry.item.url !== body.url);
  takeReply(data);
  announce();
  return true;
}

/** Posts a media report; true when the app answered it, which confirms the entry. */
export function sendMedia(body) {
  let running = inFlight.get(body.url);
  if (!running) {
    running = deliver(body).finally(() => inFlight.delete(body.url));
    inFlight.set(body.url, running);
  }
  return running;
}

function localItem(body, kind) {
  const type = kind || detailedType(body.url, mimeOf(body.responseHeaders));
  return {
    id: `local-${nextLocalId++}`,
    url: body.url,
    text: body.file || body.url,
    info: fileNameOf(body.url) || body.file || "",
    pageUrl: body.tabUrl || null,
    isImage: type === "image",
    kind: type === "document" ? "doc" : type === "other" ? undefined : type,
    provider: "",
  };
}

/** Adds an address once and sends it on. Resolves false when it did not reach the app. */
export function addDetection(body, kind) {
  if (known.has(body.url) || findAppItem(body.url) || findWaiting(body.url)) return Promise.resolve(false);
  known.set(body.url, true);
  waiting.push({ item: localItem(body, kind), body });
  if (waiting.length > UNCONFIRMED_LIMIT) waiting.splice(0, waiting.length - UNCONFIRMED_LIMIT);
  announce();
  return sendMedia(body);
}

export function dropDetection(url) {
  known.delete(url);
  const before = waiting.length;
  waiting = waiting.filter(entry => entry.item.url !== url);
  if (waiting.length !== before) announce();
}

export async function resendWaiting() {
  const batch = waiting.filter(entry => !inFlight.has(entry.body.url)).slice(0, RESEND_PER_SYNC);
  for (const entry of batch) {
    if (!(await sendMedia(entry.body))) break;
  }
}

export function forgetAll() {
  const gone = appItems.map(item => item.url);
  appItems = [];
  waiting = [];
  known.clear();
  departed(gone);
  announce();
}

keep("detections", {
  dump: () => ({ appItems, waiting, nextLocalId, known: known.entries() }),
  load: saved => {
    appItems = saved.appItems || [];
    waiting = saved.waiting || [];
    nextLocalId = saved.nextLocalId || 1;
    known.load(saved.known);
  },
});
