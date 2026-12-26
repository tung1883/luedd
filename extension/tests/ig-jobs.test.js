import { mock, test } from "node:test";
import assert from "node:assert/strict";

const STORY = "https://www.instagram.com/stories/someone";
let tabs = [], replies = {}, opened = [], closed = [], posts = [];
let nextId = 100, whileOpening = async () => {}, answer = { ok: true, posts: 0, reels: 1 }, reachable = true;

mock.timers.enable({ apis: ["setInterval", "Date"] });
globalThis.chrome = {
  runtime: { id: "x", getURL: s => s },
  storage: { local: { get: async () => ({}), set: async () => {} } },
  tabs: {
    query: async () => tabs,
    get: async id => tabs.find(t => t.id === id) ?? Promise.reject(new Error("no tab")),
    create: async ({ url }) => { await whileOpening(); const tab = { id: nextId++, url }; tabs.push(tab); opened.push(tab.id); return tab; },
    remove: async id => { closed.push(id); tabs = tabs.filter(t => t.id !== id); },
    sendMessage: async (id, message) => (message.type === "ig-ping" ? { ok: true } : replies[id] ?? replies.other),
  },
};
globalThis.fetch = async (url, { body }) => {
  if (!reachable) throw new Error("refused");
  posts.push([url, body]);
  return { ok: true, text: async () => JSON.stringify(answer) };
};

const state = await import("../background/app-state.js");
const { followRequests } = await import("../background/ig-jobs.js");
const { instagramHandlers } = await import("../background/ig-requests.js");
const { instagramStoryKey } = await import("../lib/page-address.js");

const settle = async () => { for (let i = 0; i < 30; i++) await new Promise(resolve => setImmediate(resolve)); };
const step = async () => { mock.timers.tick(5000); await settle(); };
async function reset(openTabs, tabReplies) {
  state.setConnected(true);
  state.setAppEnabled(true);
  whileOpening = async () => {};
  await followRequests({ igCapture: [] });
  tabs = openTabs; replies = tabReplies; opened = []; closed = []; posts = [];
}

test("the story tab that is already open is asked, whatever frame it shows", async () => {
  await reset([{ id: 1, url: STORY + "/9001/" }], { 1: { ok: true } });
  await followRequests({ igCapture: [STORY] });
  await step();
  assert.deepEqual([opened, closed], [[], []]);
});

test("a tab that cannot supply the story is replaced by a fresh one, and only that is closed", async () => {
  await reset([{ id: 1, url: STORY + "/9001/" }], { 1: { ok: false }, other: { ok: false } });
  await followRequests({ igCapture: [STORY] });
  await step();
  await step();
  assert.equal(opened.length, 1);
  replies.other = { ok: true };
  await step();
  assert.deepEqual(closed, opened);
  assert.deepEqual(tabs.map(t => t.id), [1]);
});

test("a fresh tab is closed when the app stopped asking while it opened", async () => {
  await reset([{ id: 1, url: STORY }], { 1: { ok: false } });
  await followRequests({ igCapture: [STORY] });
  whileOpening = () => followRequests({ igCapture: [] });
  await step();
  assert.equal(opened.length, 1);
  assert.deepEqual(closed, opened);
});

test("page data is confirmed only when the app took it", async () => {
  await reset([], {});
  const send = () => instagramHandlers["ig-json"]({ json: { a: 1 } });
  assert.deepEqual(await send(), { ok: true, reels: 1 });
  answer = { ok: false };
  assert.deepEqual(await send(), { ok: false, reels: 0 });
  reachable = false;
  assert.equal((await send()).ok, false);
  assert.deepEqual(await instagramHandlers["ig-ready"]({}), { ok: false });
  assert.deepEqual(await send(), { ok: false, waiting: true });
});

test("story addresses", () => {
  assert.equal(instagramStoryKey(STORY + "/9001/?x=1"), "u:someone");
  assert.equal(instagramStoryKey("https://www.instagram.com/stories/highlights/777/"), "h:777");
  assert.equal(instagramStoryKey("https://www.instagram.com/stories/highlights/"), null);
  assert.equal(instagramStoryKey("https://www.instagram.com/p/abc/"), null);
  assert.equal(instagramStoryKey("https://example.com/stories/someone/"), null);
});
