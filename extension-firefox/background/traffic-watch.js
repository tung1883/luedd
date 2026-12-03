import { BoundedMap } from "../lib/bounded.js";
import { APP_ORIGIN } from "../lib/defaults.js";
import { toHeaderMap } from "../lib/headers.js";
import { judgeResponse, methodAllowed } from "../lib/request-rules.js";
import { parseWebUrl } from "../lib/urls.js";
import { config, hasConfig, isActive } from "./app-state.js";
import { ext, isOwnPage } from "./browser-api.js";
import { ready } from "./lifecycle.js";
import { guard } from "./log.js";
import { reportMedia } from "./media-report.js";
import { considerForSniffing } from "./playlist-sniffer.js";

const pending = new BoundedMap(1000, 60000);
const FILTER = { urls: ["http://*/*", "https://*/*"] };
let attached = false;

const fromUs = details =>
  details.url.startsWith(APP_ORIGIN) ||
  isOwnPage(details.originUrl) ||
  (typeof details.initiator === "string" && isOwnPage(details.initiator + "/"));

function onSent(details) {
  if (fromUs(details)) return;
  const url = parseWebUrl(details.url);
  if (!url) return;
  if (hasConfig() && !methodAllowed(details.method, url.hostname, config().matchingHosts)) return;
  pending.set(details.requestId, { headers: toHeaderMap(details.requestHeaders) });
}

const judge = guard("response", async (details, request) => {
  await ready;
  if (!isActive()) return;
  const response = {
    url: details.url,
    method: details.method,
    status: details.statusCode,
    headers: toHeaderMap(details.responseHeaders),
  };
  const verdict = judgeResponse(response, config());
  if (!verdict.report && !verdict.sniff) return;
  const found = {
    url: details.url,
    method: details.method,
    tabId: details.tabId,
    storeId: details.cookieStoreId,
    requestHeaders: request.headers,
    responseHeaders: response.headers,
  };
  if (verdict.report) await reportMedia(found);
  else considerForSniffing(found);
});

// the pending entry is taken at once: a redirect reuses the request id straight away
function onAnswered(details) {
  const request = pending.take(details.requestId);
  if (request) judge(details, request);
}

function onFailed(details) {
  pending.delete(details.requestId);
}

// Chrome hides Cookie, Referer and friends unless asked for with "extraHeaders".
function options(base, enumName) {
  const extra = ext.webRequest[enumName]?.EXTRA_HEADERS;
  return extra ? [base, extra] : [base];
}

export function setWatching(wanted) {
  if (wanted === attached) return;
  attached = wanted;
  const web = ext.webRequest;
  if (wanted) {
    web.onSendHeaders.addListener(onSent, FILTER, options("requestHeaders", "OnSendHeadersOptions"));
    web.onHeadersReceived.addListener(onAnswered, FILTER, options("responseHeaders", "OnHeadersReceivedOptions"));
    web.onErrorOccurred.addListener(onFailed, FILTER);
  } else {
    web.onSendHeaders.removeListener(onSent);
    web.onHeadersReceived.removeListener(onAnswered);
    web.onErrorOccurred.removeListener(onFailed);
    pending.clear();
  }
}
