import { test } from "node:test";
import assert from "node:assert/strict";
import { instagramProfileUser, instagramShortcode, isGenericTitle, isOfferablePage, normalizePageUrl } from "../lib/page-address.js";
import { hostInList, shortenMiddle } from "../lib/urls.js";

test("drops fragment, trailing slash and tracking parameters", () => {
  assert.equal(normalizePageUrl("https://www.instagram.com/p/abc/?img_index=2&igsh=x#c"), "https://www.instagram.com/p/abc");
  assert.equal(
    normalizePageUrl("https://www.youtube.com/watch?v=ID&si=1&utm_source=a&feature=share&t=5&__x=1&_r=1"),
    "https://www.youtube.com/watch?v=ID&t=5",
  );
  assert.equal(normalizePageUrl("https://a.example/x?hl=en&fbclid=1&ref_src=2&ref_url=3&source=4&igshid=5"), "https://a.example/x");
  assert.equal(normalizePageUrl("https://a.example/"), "https://a.example");
});

test("search pages, home pages and non-web addresses are not offered", () => {
  for (const url of ["chrome://newtab", "https://youtube.com/", "https://youtube.com/?utm_source=x",
    "https://youtube.com/results?search_query=a", "https://x.com/search?q=a"]) {
    assert.equal(isOfferablePage(url), false, url);
  }
  assert.equal(isOfferablePage("https://youtube.com/watch?v=1"), true);
  assert.equal(isOfferablePage("https://x.com/searching"), true);
});

test("generic titles", () => {
  const page = "https://www.youtube.com/watch?v=1";
  for (const title of ["", "ab", "YouTube", "(3) YouTube", "youtube.com/watch?v=1", "https://x.example", "www.youtube.com", "Instagram"]) {
    assert.equal(isGenericTitle(title, page), true, title);
  }
  assert.equal(isGenericTitle("A real video - YouTube", page), false);
  assert.equal(isGenericTitle("Vol. 2 highlights", page), false);
});

test("instagram addresses", () => {
  assert.equal(instagramShortcode("https://www.instagram.com/reel/Ab_-1/"), "Ab_-1");
  assert.equal(instagramShortcode("https://www.instagram.com/someone/p/XYZ"), "XYZ");
  assert.equal(instagramShortcode("https://www.instagram.com/reels/audio/123"), null);
  assert.equal(instagramShortcode("https://example.com/p/XYZ"), null);
  assert.equal(instagramProfileUser("https://www.instagram.com/some.one/"), "some.one");
  assert.equal(instagramProfileUser("https://www.instagram.com/some.one/reels/"), "some.one");
  assert.equal(instagramProfileUser("https://www.instagram.com/explore/"), null);
});

test("host lists and shortening", () => {
  assert.equal(hostInList("m.youtube.com", ["youtube.com"]), true);
  assert.equal(hostInList("notyoutube.com", ["youtube.com"]), false);
  assert.equal(shortenMiddle("short", 10), "short");
  const cut = shortenMiddle("abcdefghijklmnopqrstuvwxyz", 11);
  assert.equal(cut.length, 11);
  assert.equal(cut, "abcde\u2026vwxyz");
});
