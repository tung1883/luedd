import { hasConfig, isActive, loadUserSwitch, onStateChange } from "./app-state.js";
import { ext } from "./browser-api.js";
import { onDeparture, onListChange } from "./detection-list.js";
import { listenForDownloads } from "./download-takeover.js";
import { stopAllJobs } from "./ig-jobs.js";
import { createImageMenu, listenForMenu } from "./image-menu.js";
import { markReady } from "./lifecycle.js";
import { guard, log } from "./log.js";
import { listenForMessages } from "./message-router.js";
import { pagesLeftList } from "./page-offers.js";
import { restoreAll } from "./session-store.js";
import { ALARM, ensureAlarm, startTicking, syncNow, waitFor } from "./sync-cycle.js";
import { listenForTabs } from "./tab-events.js";
import { refreshToolbar } from "./toolbar.js";
import { setWatching } from "./traffic-watch.js";

// Every listener is registered here, synchronously, so a woken worker misses nothing.
// Traffic listeners start attached and come off once monitoring is known to be off.
setWatching(true);
listenForMessages();
listenForTabs();
listenForDownloads();
listenForMenu();

const wake = guard("wake", syncNow);
const installed = () => { createImageMenu(); wake(); };
ext.runtime.onInstalled.addListener(installed);
ext.runtime.onStartup.addListener(installed);
ext.alarms.onAlarm.addListener(alarm => { if (alarm.name === ALARM) wake(); });

let started = false;
let wasActive = true;
function applyState() {
  if (!started) return;
  const active = isActive();
  setWatching(active);
  if (wasActive && !active) stopAllJobs();
  wasActive = active;
  refreshToolbar();
}
onStateChange(applyState);
onListChange(() => { if (started) refreshToolbar(); });
onDeparture(pagesLeftList);

async function start() {
  const restored = restoreAll().then(loadUserSwitch);
  waitFor(restored);
  try {
    await restored;
    // with nothing remembered, events wait until the app has been asked once
    if (!hasConfig()) await syncNow();
  } catch (error) {
    log.warn("startup", error?.message || error);
  }
  started = true;
  markReady();
  applyState();
  startTicking();
  wake();
  await ensureAlarm();
}

guard("start", start)();
