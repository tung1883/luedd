import { canonicalMagnet, isMagnet, magnetName } from "../lib/magnet.js";
import { isUserEnabled } from "./app-state.js";
import { userAgent } from "./browser-api.js";
import { addDetection, dropDetection, findAppItem } from "./detection-list.js";

/** Works while monitoring is off in the app: clicking a magnet link is explicit. */
async function magnet(message, sender) {
  if (!isUserEnabled() || !isMagnet(message.url)) return { ok: false };
  const url = canonicalMagnet(message.url);
  if (findAppItem(url)) return { ok: true };
  dropDetection(url); // a repeated click sends it again
  const ok = await addDetection({
    url,
    file: magnetName(url),
    requestHeaders: {},
    responseHeaders: {},
    cookie: "",
    method: "GET",
    userAgent: userAgent(),
    tabUrl: message.pageUrl || sender.tab?.url || null,
    tabId: sender.tab ? String(sender.tab.id) : null,
  }, "torrent");
  // the page falls back to the system handler, so do not deliver it later too
  if (!ok) dropDetection(url);
  return { ok };
}

export const magnetHandlers = { magnet };
