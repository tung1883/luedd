import { isActive, isConnected } from "./app-state.js";
import { ext } from "./browser-api.js";
import { listItems } from "./detection-list.js";
import { log } from "./log.js";

const icons = suffix => ({
  16: `/icon16${suffix}.png`,
  48: `/icon48${suffix}.png`,
  128: `/icon128${suffix}.png`,
});

let wanted = "";
let painting = Promise.resolve();

async function paint(active, count, popup) {
  await ext.action.setIcon({ path: icons(active ? "" : "-mono") });
  await ext.action.setBadgeBackgroundColor({ color: "#2F6F96" });
  await ext.action.setBadgeText({ text: count ? String(count) : "" });
  await ext.action.setPopup({ popup });
}

export function refreshToolbar() {
  const active = isActive();
  const count = listItems().length;
  const popup = isConnected() || count ? "/ui/popup.html" : "/ui/offline.html";
  const key = `${active} ${count} ${popup}`;
  if (key === wanted) return painting;
  wanted = key;
  // one after another, so an older look never lands on top of a newer one
  painting = painting.then(() => paint(active, count, popup)).catch(error => {
    wanted = "";
    log.warn("toolbar", error?.message);
  });
  return painting;
}
