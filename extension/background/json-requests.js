import { inBatches, jsonFolderName, queueableAssets } from "../lib/json-assets.js";
import { isWebUrl } from "../lib/urls.js";
import { post } from "./app-link.js";
import { isUserEnabled } from "./app-state.js";
import { cookieHeader } from "./browser-api.js";

const LONG = { timeout: 120000 };

async function seen({ url }, sender) {
  if (!isUserEnabled() || !isWebUrl(url)) return;
  await post("/json/catch", { url, cookie: await cookieHeader(url, sender.tab?.cookieStoreId) });
}

async function action({ url, action: wanted }, sender) {
  if (!isWebUrl(url)) return { ok: false };
  const cookie = await cookieHeader(url, sender.tab?.cookieStoreId);
  if (wanted === "review") {
    const { data } = await post("/json/open", { url, cookie });
    return { ok: data?.ok === true };
  }
  const scan = await post("/json/scan", { url, cookie }, LONG);
  if (scan.data?.ok !== true) return { ok: false };
  const assets = queueableAssets(scan.data.assets);
  if (!assets.length) return { ok: false };
  const root = jsonFolderName(url);
  for (const batch of inBatches(assets)) {
    const { data } = await post("/json/queue", { assets: batch, root, source: url, cookie }, LONG);
    if (!data || data.error) return { ok: false };
  }
  return { ok: true };
}

export const jsonHandlers = { "json-seen": seen, "json-action": action };
