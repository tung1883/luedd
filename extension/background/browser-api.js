export const ext = globalThis.browser?.runtime ? globalThis.browser : globalThis.chrome;

export const userAgent = () => globalThis.navigator?.userAgent || "";

export const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

export async function getTab(tabId) {
  if (typeof tabId !== "number" || tabId < 0) return null;
  try {
    return await ext.tabs.get(tabId);
  } catch {
    return null;
  }
}

export async function queryTabs(filter = {}) {
  try {
    return await ext.tabs.query(filter);
  } catch {
    return [];
  }
}

/** Resolves with the tab's reply, or null when nothing there is listening. */
export async function tellTab(tabId, message) {
  try {
    return (await ext.tabs.sendMessage(tabId, message)) ?? null;
  } catch {
    return null;
  }
}

/** Cookie header for an address, read from the cookie store. */
export async function cookieHeader(url, storeId) {
  try {
    const query = storeId ? { url, storeId } : { url };
    const cookies = await ext.cookies.getAll(query);
    return cookies.map(c => (c.name ? `${c.name}=${c.value}` : c.value)).join("; ");
  } catch {
    return "";
  }
}

export const isOwnPage = url => typeof url === "string" && url.startsWith(ext.runtime.getURL(""));
