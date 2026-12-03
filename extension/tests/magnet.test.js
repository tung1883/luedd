import { test } from "node:test";
import assert from "node:assert/strict";
import { canonicalMagnet, isMagnet, magnetName } from "../lib/magnet.js";

test("name comes from dn", () => {
  assert.equal(magnetName("magnet:?xt=urn:btih:abc&dn=My+File%20%282%29"), "My File (2)");
});

test("otherwise a shortened info hash", () => {
  assert.equal(magnetName("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"), "magnet 0123456789ab\u2026");
  assert.equal(magnetName("magnet:?tr=x"), "magnet link");
});

test("scheme handling", () => {
  assert.equal(isMagnet("MAGNET:?xt=urn:btih:a"), true);
  assert.equal(isMagnet("https://a.example"), false);
  assert.equal(canonicalMagnet("MAGNET:?dn=A"), "magnet:?dn=A");
});
