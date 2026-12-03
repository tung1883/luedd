import { ext } from "./browser-api.js";
import { ready } from "./lifecycle.js";
import { guard } from "./log.js";
import { forgetPageTab, pageChanged, titleChanged } from "./page-offers.js";
import { forgetTab, navigationCommitted, navigationStarted } from "./tab-media.js";

export function listenForTabs() {
  ext.tabs.onUpdated.addListener(guard("tab update", async (tabId, change, tab) => {
    if (change.url || change.status === "complete") pageChanged(tabId);
    if (change.title) await titleChanged(tab);
  }));

  ext.tabs.onRemoved.addListener(guard("tab closed", async tabId => {
    await ready;
    forgetTab(tabId);
    forgetPageTab(tabId);
  }));

  const nav = ext.webNavigation;
  nav.onBeforeNavigate.addListener(details => {
    if (details.frameId === 0) navigationStarted(details.tabId);
  });
  nav.onCommitted.addListener(guard("navigation", async details => {
    if (details.frameId !== 0) return;
    const at = Date.now();
    await ready;
    navigationCommitted(details.tabId, at);
    pageChanged(details.tabId);
  }));
  nav.onHistoryStateUpdated.addListener(details => {
    if (details.frameId === 0) pageChanged(details.tabId);
  });
}
