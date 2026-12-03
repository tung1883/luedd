import { test } from "node:test";
import assert from "node:assert/strict";
import { barKind, detailedType, listType } from "../lib/media-kind.js";

test("on-page button kinds", () => {
  assert.equal(barKind("https://a.example/x.m3u8"), "stream");
  assert.equal(barKind("https://a.example/api", "application/dash+xml"), "stream");
  assert.equal(barKind("https://a.example/api", "audio/x-mpegurl"), "stream");
  assert.equal(barKind("https://a.example/x.mp4?t=1"), "video");
  assert.equal(barKind("https://a.example/x", "audio/mpeg; a=b"), "audio");
  assert.equal(barKind("https://a.example/x.PNG"), "image");
  assert.equal(barKind("https://a.example/x.pdf"), "other");
  assert.equal(barKind("magnet:?xt=urn:btih:a"), "other");
});

test("list types prefer the app's kind", () => {
  assert.equal(listType({ url: "https://a.example/x", kind: "hls" }), "hls");
  assert.equal(listType({ url: "https://a.example/x", kind: "doc" }), "document");
  assert.equal(listType({ url: "magnet:?x", kind: "torrent" }), "other");
  assert.equal(listType({ url: "https://a.example/x", isImage: true }), "image");
  assert.equal(listType({ url: "https://a.example/x.mpd" }), "dash");
  assert.equal(detailedType("https://a.example/x.docx"), "document");
});
