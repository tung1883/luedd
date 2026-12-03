import { extensionOf, extensionOfUrl, fileNameOf, hostInList, normalizeExtList, parseWebUrl } from "../lib/urls.js";
import { post } from "./app-link.js";
import { config, isActive } from "./app-state.js";
import { cookieHeader, ext, userAgent } from "./browser-api.js";
import { takeReply } from "./detection-list.js";
import { ready } from "./lifecycle.js";
import { log } from "./log.js";

const baseOf = path => String(path || "").split(/[\\/]/).pop();

function wanted(item, url) {
  if (item.byExtensionId === ext.runtime.id) return false;
  const parsed = parseWebUrl(url);
  if (!parsed || hostInList(parsed.hostname, config().blockedHosts)) return false;
  const kind = extensionOf(item.filename) || extensionOfUrl(url);
  return kind !== "" && normalizeExtList(config().fileExts).has(kind);
}

async function takeOver(item) {
  await ready;
  const url = item.finalUrl || item.url;
  if (!isActive() || !wanted(item, url)) return;
  const agent = userAgent();
  const requestHeaders = { "User-Agent": [agent] };
  if (item.referrer) requestHeaders.Referer = [item.referrer];
  const size = item.fileSize > 0 ? item.fileSize : item.totalBytes;
  const { ok, data } = await post("/download", {
    url,
    cookie: await cookieHeader(url, item.cookieStoreId),
    requestHeaders,
    responseHeaders: {},
    userAgent: agent,
    filename: baseOf(item.filename) || fileNameOf(url) || null,
    fileSize: size > 0 ? size : null,
    mimeType: item.mime || null,
  });
  if (!ok) return; // the browser keeps a download the app did not receive
  takeReply(data);
  await ext.downloads.cancel(item.id);
  await ext.downloads.erase({ id: item.id });
}

/** Chrome only: Firefox has no filename event, so nothing is taken over there. */
export function listenForDownloads() {
  ext.downloads?.onDeterminingFilename?.addListener((item, suggest) => {
    takeOver(item)
      .catch(error => log.warn("download takeover", error?.message))
      .finally(() => {
        try {
          suggest();
        } catch {
          log.debug("download already gone");
        }
      });
    return true;
  });
}
