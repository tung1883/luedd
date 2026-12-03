import { isWebUrl } from "../lib/urls.js";
import { post } from "./app-link.js";
import { cookieHeader, ext, userAgent } from "./browser-api.js";
import { takeReply } from "./detection-list.js";
import { ready } from "./lifecycle.js";
import { guard } from "./log.js";

const MENU_ID = "luedd-image";

export const createImageMenu = guard("context menu", async () => {
  await ext.contextMenus.removeAll();
  ext.contextMenus.create({ id: MENU_ID, title: "Download Image with Lüdd", contexts: ["image"] });
});

const clicked = guard("image download", async (info, tab) => {
  if (info.menuItemId !== MENU_ID) return;
  await ready;
  const url = [info.srcUrl, info.linkUrl, info.pageUrl].find(isWebUrl);
  if (!url) return;
  const agent = userAgent();
  const requestHeaders = { "User-Agent": [agent] };
  if (info.pageUrl) requestHeaders.Referer = [info.pageUrl];
  const { data } = await post("/download", {
    url,
    cookie: await cookieHeader(url, tab?.cookieStoreId),
    requestHeaders,
    responseHeaders: {},
    userAgent: agent,
    filename: null,
    fileSize: null,
    mimeType: null,
  });
  takeReply(data);
});

export function listenForMenu() {
  ext.contextMenus.onClicked.addListener(clicked);
}
