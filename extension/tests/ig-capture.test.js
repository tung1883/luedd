import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const source = name => readFileSync(new URL("../" + name, import.meta.url), "utf8");
const settle = async () => { for (let i = 0; i < 30; i++) await new Promise(resolve => setImmediate(resolve)); };

const story = (user, pk = "9001") => ({ data: { reels: [
  { id: "42", user: { username: user }, items: [{ pk, image_versions2: { candidates: [{ url: "https://x/a.jpg" }] } }] },
] } });
const highlight = id => ({ reel: { id: "highlight:" + id, user: { username: "someone" }, items: [{ pk: "1", video_versions: [{ url: "https://x/a.mp4" }] }] } });
const scriptTag = json => ({ textContent: JSON.stringify(json) });

/** An Instagram page running the real content script. `app` decides what the background answers. */
function openPage({ path = "/stories/someone/9001/", embedded = [], html = [], app, hook = false }) {
  const sent = [], fetched = [], intervals = [], onMessage = [];
  let onRequest;
  const window = {
    innerHeight: 900,
    addEventListener: (type, f) => { if (type === "message") onMessage.push(f); },
    postMessage: data => { for (const f of [...onMessage]) f({ source: window, data }); },
    fetch: async () => ({ clone: () => ({ text: async () => JSON.stringify(story("hooked")) }) }),
  };
  const context = vm.createContext({
    window,
    console: { log() {} },
    location: { pathname: path, origin: "https://www.instagram.com" },
    document: { querySelectorAll: s => (s.includes("application/json") ? embedded : []), querySelector: () => null, body: null, title: "" },
    XMLHttpRequest: class { open() {} },
    DOMParser: class { parseFromString() { return { querySelectorAll: () => html }; } },
    fetch: async url => { fetched.push(url); return { ok: true, text: async () => "" }; },
    setInterval: f => intervals.push(f),
    setTimeout: f => intervals.push(f),
    clearTimeout() {},
    chrome: { runtime: {
      id: "x",
      onMessage: { addListener: f => { onRequest = f; } },
      sendMessage: async message => { sent.push(message); return app(message); },
    } },
  });
  if (hook) vm.runInContext(source("ig-hook.js"), context);
  return {
    window, sent, fetched,
    start: () => vm.runInContext(source("content-ig.js"), context),
    tick: async () => { for (const f of [...intervals]) f(); await settle(); },
    request: url => new Promise(resolve => onRequest({ type: "ig-capture-req", url }, {}, resolve)),
    data: () => sent.filter(m => m.type === "ig-json"),
  };
}

const running = m => (m.type === "ig-json" ? { ok: true, reels: 1 } : { ok: true });
const closed = m => (m.type === "ig-json" ? { ok: false, waiting: true } : { ok: false });

test("a story loaded while the app is closed is delivered once it runs", async () => {
  let app = closed;
  const page = openPage({ embedded: [scriptTag(story("someone"))], app: m => app(m) });
  page.start();
  await page.tick();
  await page.tick();
  assert.equal(page.data().length, 0);
  app = running;
  await page.tick();
  await page.tick();
  assert.equal(page.data().length, 1);
});

test("data survives the app closing in the middle and a background that does not answer", async () => {
  let answers = [{ ok: false, waiting: true }, null, undefined, { ok: true, reels: 1 }];
  const page = openPage({ embedded: [scriptTag(story("someone"))], app: m => (m.type === "ig-json" ? answers.shift() : { ok: true }) });
  page.start();
  for (let i = 0; i < 6; i++) await page.tick();
  assert.equal(page.data().length, 4);
});

test("data a running app refuses is given up and does not block the rest", async () => {
  const page = openPage({
    embedded: [scriptTag(story("refused")), scriptTag(story("wanted"))],
    app: m => (m.type === "ig-json" ? { ok: !JSON.stringify(m.json).includes("refused") } : { ok: true }),
  });
  page.start();
  for (let i = 0; i < 5; i++) await page.tick();
  const users = page.data().map(m => m.json.data.reels[0].user.username);
  assert.deepEqual(users, ["refused", "refused", "refused", "wanted"]);
});

test("feed data is dropped before a story when too much is waiting", async () => {
  let app = closed;
  const page = openPage({ app: m => app(m) });
  page.start();
  page.window.postMessage({ __ludd: "ig-json", url: "/s", size: 10, json: story("someone") });
  for (let i = 0; i < 60; i++) page.window.postMessage({ __ludd: "ig-json", url: "/feed", size: 10, json: { feed: i } });
  await settle();
  app = running;
  await page.tick();
  assert.equal(page.data().length, 40);
  assert.equal(page.data()[0].url, "/s");
  assert.equal(page.data().at(-1).json.feed, 59);
});

test("a delivered story is handed over again when asked, for any of its frames", async () => {
  const page = openPage({ embedded: [scriptTag(story("Some.One"))], app: running });
  page.start();
  await page.tick();
  for (const path of ["some.one", "some.one/", "some.one/123/"]) {
    assert.deepEqual({ ...(await page.request("https://www.instagram.com/stories/" + path)) }, { ok: true }, path);
  }
  assert.equal(page.data().length, 4);
  assert.equal(page.data()[1].json.user.username, "Some.One");
  assert.equal(page.fetched.length, 0);
});

test("a story the page does not have is read from its own page, at most once a minute", async () => {
  const page = openPage({ html: [scriptTag(highlight("777"))], app: running });
  page.start();
  assert.equal((await page.request("https://www.instagram.com/stories/highlights/777/")).ok, true);
  assert.deepEqual(page.fetched, ["/stories/highlights/777/"]);
  assert.equal((await page.request("https://www.instagram.com/stories/nobody/")).ok, false);
  assert.equal((await page.request("https://www.instagram.com/stories/nobody/")).ok, false);
  assert.deepEqual(page.fetched, ["/stories/highlights/777/", "/stories/nobody/"]);
});

test("a story the app did not recognise does not count as captured", async () => {
  const page = openPage({ embedded: [scriptTag(story("someone"))], app: m => (m.type === "ig-json" ? { ok: true, reels: 0 } : { ok: true }) });
  page.start();
  await page.tick();
  assert.equal((await page.request("https://www.instagram.com/stories/someone")).ok, false);
});

test("responses copied before the content script starts are not lost", async () => {
  const page = openPage({ hook: true, app: running });
  await page.window.fetch("https://www.instagram.com/graphql/query");
  await settle();
  assert.equal(page.data().length, 0);
  page.start();
  await page.tick();
  assert.equal(page.data().length, 1);
  await page.window.fetch("https://www.instagram.com/graphql/query");
  await settle();
  assert.equal(page.data().length, 2);
});
