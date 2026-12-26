import { instagramProfileUser, instagramStoryKey, normalizePageUrl } from "../lib/page-address.js";
import { post } from "./app-link.js";
import { isActive } from "./app-state.js";
import { cookieHeader, ext, getTab, queryTabs, tellTab, userAgent } from "./browser-api.js";
import { guard, log } from "./log.js";
import { changed, keep } from "./session-store.js";

// Work the app asks of the browser on Instagram.
const ORIGIN = "https://www.instagram.com/";
const COOKIE_EVERY = 60000;
const SCROLL_EVERY = 4000;
const SCROLL_LIMIT = 15 * 60000;
const CAPTURE_EVERY = 5000;
const CAPTURE_LIMIT = 40000;
const CAPTURE_PARALLEL = 3;
const CAPTURE_PAUSE = 60000;

let cookieSentAt = 0;
let scroll = null; // { user, startedAt, tabId, windowId, opened }
let scrollGivenUp = null;
const captures = new Map(); // address -> { url, startedAt, tabId, opened }
const rested = new Map(); // address -> time it was finished or given up
const timers = new Map();
const busy = new Set();

const save = () => changed("igJobs");

export function isJobTab(tabId) {
  if (scroll?.opened && scroll.tabId === tabId) return true;
  return [...captures.values()].some(job => job.opened && job.tabId === tabId);
}

export async function shareSession() {
  if (!isActive() || Date.now() - cookieSentAt < COOKIE_EVERY) return;
  const cookie = await cookieHeader(ORIGIN);
  if (!/(^|;\s*)sessionid=/.test(cookie)) return;
  if (Date.now() - cookieSentAt < COOKIE_EVERY) return;
  cookieSentAt = Date.now();
  save();
  const { ok } = await post("/ig/cookie", { cookie, ua: userAgent() });
  if (!ok) cookieSentAt = 0;
}

const isLive = async tabId => Boolean((await tellTab(tabId, { type: "ig-ping" }))?.ok);

async function findLiveTab(matches) {
  for (const tab of await queryTabs({ url: "*://*.instagram.com/*" })) {
    if (tab.url && matches(tab.url) && (await isLive(tab.id))) return tab;
  }
  return null;
}

function every(key, ms, step) {
  if (!timers.has(key)) timers.set(key, setInterval(guard(key, step), ms));
}

function stopTimer(key) {
  clearInterval(timers.get(key));
  timers.delete(key);
}

// ---- profile scrolling ----

async function openPopupWindow(url) {
  const shape = { url, type: "popup", width: 520, height: 720 };
  try {
    return await ext.windows.create({ ...shape, focused: false });
  } catch {
    return await ext.windows.create(shape); // some browsers reject `focused`
  }
}

async function closeScrollWindow(job) {
  if (!job.opened || job.windowId == null) return;
  try {
    await ext.windows.remove(job.windowId);
  } catch {
    log.debug("scroll window already closed");
  }
}

async function stopScroll() {
  stopTimer("scroll");
  const job = scroll;
  scroll = null;
  save();
  if (job) await closeScrollWindow(job);
}

async function scrollStep() {
  const job = scroll;
  if (!job || job.tabId == null) return;
  if (Date.now() - job.startedAt > SCROLL_LIMIT) {
    scrollGivenUp = job.user;
    await stopScroll();
  } else if (!(await getTab(job.tabId))) {
    if (scroll === job) await stopScroll();
  } else {
    await tellTab(job.tabId, { type: "ig-autoscroll" });
  }
}

async function startScroll(user) {
  const job = { user, startedAt: Date.now(), tabId: null, windowId: null, opened: false };
  scroll = job;
  const wanted = user.toLowerCase();
  const existing = await findLiveTab(url => instagramProfileUser(url)?.toLowerCase() === wanted);
  if (existing) {
    job.tabId = existing.id;
  } else {
    const created = await openPopupWindow(ORIGIN + encodeURIComponent(user) + "/");
    job.windowId = created.id;
    job.tabId = created.tabs?.[0]?.id ?? null;
    job.opened = true;
  }
  save();
  every("scroll", SCROLL_EVERY, scrollStep);
}

async function followScrollRequest(user) {
  if (!user) scrollGivenUp = null;
  if (scroll && scroll.user !== user) await stopScroll();
  if (!user || user === scrollGivenUp) return;
  if (scroll) {
    every("scroll", SCROLL_EVERY, scrollStep); // resume after a suspended worker
    return;
  }
  try {
    await startScroll(user);
  } catch (error) {
    scroll = null;
    log.warn("could not open the profile", error?.message);
  }
}

// ---- page capture ----

async function closeCaptureTab(job) {
  if (!job.opened || job.tabId == null) return;
  try {
    await ext.tabs.remove(job.tabId);
  } catch {
    log.debug("capture tab already closed");
  }
}

async function endCapture(job, { rest = false } = {}) {
  if (captures.get(job.url) !== job) return;
  stopTimer("capture " + job.url);
  captures.delete(job.url);
  if (rest) rested.set(job.url, Date.now());
  save();
  await closeCaptureTab(job);
}

async function openCaptureTab(job) {
  const tab = await ext.tabs.create({ url: job.url, active: false });
  job.tabId = tab.id;
  job.opened = true;
}

async function useFreshTab(job) {
  try {
    await openCaptureTab(job);
  } catch (error) {
    log.warn("could not open a page to capture", error?.message);
    return;
  }
  // the app may have stopped asking while the tab was opening
  if (captures.get(job.url) === job) save();
  else await closeCaptureTab(job);
}

async function captureStep(url) {
  const job = captures.get(url);
  if (!job || job.tabId == null) return;
  if (Date.now() - job.startedAt >= CAPTURE_LIMIT) return endCapture(job, { rest: true });
  if (busy.has(url)) return;
  busy.add(url);
  try {
    if (!(await getTab(job.tabId))) return await endCapture(job);
    const reply = await tellTab(job.tabId, { type: "ig-capture-req", url });
    if (reply?.ok) await endCapture(job, { rest: true });
    else if (reply && !job.opened) await useFreshTab(job); // the user's own tab does not have it
  } finally {
    busy.delete(url);
  }
}

const runCapture = url => every("capture " + url, CAPTURE_EVERY, () => captureStep(url));

async function startCapture(url) {
  const job = { url, startedAt: Date.now(), tabId: null, opened: false };
  captures.set(url, job); // takes the slot before any waiting
  try {
    const pageOf = address => instagramStoryKey(address) || normalizePageUrl(address);
    const wanted = pageOf(url);
    const existing = await findLiveTab(address => pageOf(address) === wanted);
    if (existing) job.tabId = existing.id;
    else await openCaptureTab(job);
  } catch (error) {
    log.warn("could not open a page to capture", error?.message);
    return endCapture(job, { rest: true });
  }
  save();
  runCapture(url);
}

async function followCaptureRequests(urls) {
  const wanted = new Set(urls.filter(url => typeof url === "string" && url.startsWith(ORIGIN)));
  for (const job of [...captures.values()]) {
    if (!wanted.has(job.url)) await endCapture(job);
    else runCapture(job.url);
  }
  for (const [url, at] of rested) {
    if (!wanted.has(url) || Date.now() - at > CAPTURE_PAUSE) rested.delete(url);
  }
  for (const url of wanted) {
    if (captures.size >= CAPTURE_PARALLEL) break;
    if (!captures.has(url) && !rested.has(url)) await startCapture(url);
  }
}

// opening and closing happen one step at a time
let following = Promise.resolve();
const inTurn = task => {
  following = following.then(task).catch(error => log.warn("instagram job", error?.message));
  return following;
};

/** Brings running jobs in line with the latest `/sync` answer. */
export function followRequests(reply) {
  return inTurn(async () => {
    const active = isActive();
    await followScrollRequest(active ? reply.igScroll || null : null);
    await followCaptureRequests(active && Array.isArray(reply.igCapture) ? reply.igCapture : []);
  });
}

export function stopAllJobs() {
  return inTurn(async () => {
    await followScrollRequest(null);
    await followCaptureRequests([]);
  });
}

keep("igJobs", {
  dump: () => ({ cookieSentAt, scroll, scrollGivenUp, captures: [...captures], rested: [...rested] }),
  load: saved => {
    cookieSentAt = saved.cookieSentAt || 0;
    // a job saved before its tab existed cannot be resumed
    scroll = saved.scroll?.tabId != null ? saved.scroll : null;
    scrollGivenUp = saved.scrollGivenUp || null;
    for (const [url, job] of saved.captures || []) if (job.tabId != null) captures.set(url, job);
    for (const [url, at] of saved.rested || []) rested.set(url, at);
  },
});
