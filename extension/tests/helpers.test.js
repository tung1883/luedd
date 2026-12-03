import { test } from "node:test";
import assert from "node:assert/strict";
import { BoundedMap } from "../lib/bounded.js";
import { findSlide } from "../lib/carousel-match.js";
import { inBatches, jsonFolderName, queueableAssets } from "../lib/json-assets.js";

test("bounded map drops by size and age", () => {
  let now = 0;
  const map = new BoundedMap(2, 100, () => now);
  map.set("a", 1).set("b", 2).set("c", 3);
  assert.deepEqual(map.entries(), [["b", 2], ["c", 3]]);
  now = 101;
  assert.equal(map.get("b"), undefined);
  map.set("d", 4);
  assert.deepEqual(map.entries(), [["d", 4]]);
});

const post = [
  { media_url: "https://c.example/v/one.jpg?x=1", thumb_url: "https://c.example/v/one.jpg", is_video: false },
  { media_url: "https://c.example/v/two.mp4", thumb_url: "https://c.example/v/two_t.jpg", is_video: true },
  { media_url: "https://c.example/v/three.jpg", thumb_url: "", is_video: false },
];

test("carousel slide by its own name", () => {
  assert.equal(findSlide(post, { slides: [{ offset: 0, video: false, base: "three.jpg" }] }), 2);
});

test("carousel slide located through a neighbour", () => {
  const slides = [{ offset: -1, video: false, base: "one.jpg" }, { offset: 0, video: true, base: "" }];
  assert.equal(findSlide(post, { slides }), 1);
});

test("the only video, else nothing", () => {
  assert.equal(findSlide(post, { slides: [{ offset: 0, video: true, base: "" }] }), 1);
  assert.equal(findSlide(post, { slides: [{ offset: 0, video: false, base: "zzz.jpg" }] }), -1);
  assert.equal(findSlide([...post, post[1]], { slides: [{ offset: 0, video: true, base: "" }] }), -1);
  assert.equal(findSlide(undefined, { slides: [] }), -1);
});

test("json assets", () => {
  assert.equal(jsonFolderName("https://a.example/data/gallery.json?x=1"), "gallery");
  assert.equal(jsonFolderName("https://a.example/"), "a.example");
  const kept = queueableAssets([
    { url: "u1", name: "a", folder: "f" }, { url: "u1", name: "b" },
    { url: "u2", duplicate: true }, { url: "u3", class: "image" },
  ]);
  assert.deepEqual(kept, [{ url: "u1", name: "a", folder: "f" }, { url: "u3", name: "", folder: "", class: "image" }]);
  assert.deepEqual(inBatches([1, 2, 3], 2), [[1, 2], [3]]);
  assert.equal(inBatches(new Array(10001).fill(0)).length, 3);
});
