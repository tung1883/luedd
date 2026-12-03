import { test } from "node:test";
import assert from "node:assert/strict";
import { filterList } from "../lib/list-filter.js";

const items = [
  { text: "Holiday film", info: "film.mp4", url: "https://cdn.example/film.mp4", pageUrl: "https://site.example/a" },
  { text: "Live show", info: "live.m3u8", url: "https://cdn.example/live.m3u8", pageUrl: "https://tv.example/b" },
  { text: "Cover", info: "c.jpg", url: "https://img.example/c.jpg", isImage: true },
  { text: "Manual", info: "m.pdf", url: "https://docs.example/m.pdf", kind: "doc" },
  { text: "Song", info: "s.mp3", url: "https://cdn.example/s.mp3" },
  { text: "Stream", info: "x", url: "https://cdn.example/x.mpd" },
];
const names = options => filterList(items, options).shown.map(i => i.text);

test("every search word must match, across fields", () => {
  assert.deepEqual(names({ query: "holiday SITE.example" }), ["Holiday film"]);
  assert.deepEqual(names({ query: "holiday tv.example" }), []);
});

test("type filter", () => {
  assert.deepEqual(names({ type: "video" }), ["Holiday film", "Live show", "Stream"]);
  assert.deepEqual(names({ type: "hls" }), ["Live show"]);
  assert.deepEqual(names({ type: "dash" }), ["Stream"]);
  assert.deepEqual(names({ type: "image" }), ["Cover"]);
  assert.deepEqual(names({ type: "audio" }), ["Song"]);
  assert.deepEqual(names({ type: "document" }), ["Manual"]);
});

test("hide words and counts", () => {
  const result = filterList(items, { hide: "cdn, manual" });
  assert.deepEqual(result.shown.map(i => i.text), ["Cover"]);
  assert.equal(result.hidden, 5);
  assert.equal(filterList(items).hidden, 0);
});
