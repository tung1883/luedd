import { readSync } from "./app-link.js";
import { applyConfig, isActive } from "./app-state.js";
import { ext } from "./browser-api.js";
import { resendWaiting, takeReply } from "./detection-list.js";
import { followRequests, shareSession } from "./ig-jobs.js";
import { guard } from "./log.js";
import { scanOpenTabs } from "./page-offers.js";

export const ALARM = "luedd-sync";
const INTERVAL_MS = 5000;

let running = null;
let restored = Promise.resolve();

export function waitFor(promise) {
  restored = promise;
}

// not awaited by syncNow: some of these wait for startup, which may be waiting on us
const afterSync = guard("after sync", async reply => {
  await followRequests(reply);
  await shareSession();
  if (isActive()) await resendWaiting();
  await scanOpenTabs();
});

async function runSync() {
  await restored;
  const { ok, data } = await readSync();
  if (!ok) return false;
  if (data && Array.isArray(data.videoList)) {
    applyConfig(data);
    takeReply(data);
    afterSync(data);
  }
  return true;
}

/** Reads the app state now; callers during a running read share its result. */
export function syncNow() {
  running ??= runSync().finally(() => { running = null; });
  return running;
}

const tick = guard("sync", syncNow);

export async function ensureAlarm() {
  // alarms cannot fire every 5 s; this one revives a suspended worker
  if (!(await ext.alarms.get(ALARM))) await ext.alarms.create(ALARM, { periodInMinutes: 0.5 });
}

export function startTicking() {
  setInterval(tick, INTERVAL_MS);
}
