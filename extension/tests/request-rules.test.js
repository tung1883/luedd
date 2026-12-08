import { test } from "node:test";
import assert from "node:assert/strict";
import { isSegmentPath, judgeResponse, methodAllowed, sniffPlaylist } from "../lib/request-rules.js";
import { dispositionFileName, resourceLength, toHeaderMap } from "../lib/headers.js";

const config = {
  requestFileExts: [".M3U8", ".MP4", ".JPG", ".TS"],
  mediaTypes: ["video/", "audio/", "image/"],
  fileExts: ["zip"],
  blockedHosts: ["ytimg.com"],
  matchingHosts: ["match.example"],
  urlPatterns: [],
};

const judge = (url, headers = {}, extra = {}, settings = config) => judgeResponse({
  url, method: "GET", status: 200,
  headers: Object.fromEntries(Object.entries(headers).map(([k, v]) => [k, [v]])),
  ...extra,
}, settings);

test("reports by extension, content type, download extension and host", () => {
  assert.equal(judge("https://a.example/v.mp4").reason, "media-extension");
  assert.equal(judge("https://a.example/stream", { "Content-Type": "video/webm; x=1" }).reason, "media-type");
  assert.equal(judge("https://a.example/f.zip").reason, "download-extension");
  assert.equal(judge("https://a.example/get", { "content-disposition": 'attachment; filename="a b.zip"' }).reason, "download-extension");
  assert.equal(judge("https://cdn.match.example/api").reason, "matching-host");
  assert.equal(judge("https://a.example/page", { "content-type": "text/html" }).report, false);
});

test("uses the built-in media extensions when the app sends none", () => {
  assert.equal(judge("https://a.example/v.mkv", {}, {}, {}).report, true);
});

test("never reports blocked hosts or segments", () => {
  assert.equal(judge("https://i.ytimg.com/v.mp4").report, false);
  for (const path of ["/a/1.ts", "/a/x.m4s", "/v/segment-12", "/v/chunk_3", "/v/frag4", "/v/seg/segment12.mp4"]) {
    assert.equal(isSegmentPath(path), true, path);
    assert.equal(judge("https://a.example" + path, { "content-type": "video/mp4" }).report, false, path);
  }
  assert.equal(isSegmentPath("/v/chunklist.m3u8"), false);
  assert.equal(judge("https://a.example/x7", { "content-type": "video/mp2t" }).report, false);
  assert.equal(judge("https://a.example/x7", { "content-type": "application/octet-stream" }).report, false);
});

test("playlists served as raw bytes under numbered paths are not lost", () => {
  const raw = { "content-type": "application/octet-stream", "content-length": "68758" };
  assert.equal(judge("https://a.example/1ebf-4da2/360p/video.m3u8", raw).reason, "media-extension");
  assert.equal(judge("https://a.example/v1/chunk_1.m3u8", raw).report, true);
  const unnamed = judge("https://a.example/1ebf/360p/video", raw);
  assert.equal(unnamed.report, false);
  assert.equal(unnamed.sniff, true);
  assert.equal(judge("https://a.example/1/data", { "content-type": "binary/octet-stream" }).sniff, true);
});

test("playlist types are always reported", () => {
  for (const type of ["application/vnd.apple.mpegurl", "application/dash+xml", "application/vnd.ms-sstr+xml"]) {
    assert.equal(judge("https://a.example/segment-1/x", { "content-type": type }, {}, {}).reason, "playlist", type);
  }
});

test("method and status limits", () => {
  assert.equal(judge("https://a.example/v.mp4", {}, { method: "POST" }).report, false);
  assert.equal(judge("https://match.example/v.mp4", {}, { method: "POST" }).report, true);
  assert.equal(methodAllowed("GET", "x.example", []), true);
  assert.equal(judge("https://a.example/v.mp4", {}, { status: 302 }).report, false);
  assert.equal(judge("ftp://a.example/v.mp4").report, false);
});

test("small images are skipped when the size is known", () => {
  const image = length => judge("https://a.example/p.jpg", length === null ? {} : { "content-type": "image/jpeg", "content-length": String(length) });
  assert.equal(image(19999).report, false);
  assert.equal(image(20000).report, true);
  assert.equal(image(null).report, true);
});

test("sniff candidates", () => {
  const sniff = (type, length, status = 200) => judge("https://a.example/data", {
    ...(type ? { "content-type": type } : {}),
    ...(length === null ? {} : { "content-length": String(length) }),
  }, { status }).sniff;
  assert.equal(sniff("text/plain", 900), true);
  assert.equal(sniff("", null), true);
  assert.equal(sniff("image/png", 500), true); // skipped as a small image, so unmatched
  assert.equal(sniff("text/plain", 6), false);
  assert.equal(sniff("text/plain", 256 * 1024 + 1), false);
  assert.equal(sniff("text/html", 900), false);
  assert.equal(sniff("text/plain", 900, 201), false);
});

test("playlist sniffing", () => {
  assert.equal(sniffPlaylist("\uFEFF#EXTM3U\n#EXT-X-VERSION:3"), "hls");
  assert.equal(sniffPlaylist('<?xml version="1.0"?>\n<MPD xmlns="x">'), "dash");
  assert.equal(sniffPlaylist("<MPDX>"), null);
  assert.equal(sniffPlaylist("hello"), null);
});

test("header helpers", () => {
  assert.deepEqual(toHeaderMap([{ name: "Set-Cookie", value: "a" }, { name: "set-cookie", value: "b" }]), { "Set-Cookie": ["a", "b"] });
  assert.equal(resourceLength({ "Content-Range": ["bytes 0-9/1234"], "Content-Length": ["10"] }, 206), 1234);
  assert.equal(resourceLength({}, 200), null);
  assert.equal(dispositionFileName("attachment; filename*=UTF-8''%C3%BC.zip"), "\u00fc.zip");
});
