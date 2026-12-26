import { findSlide } from "../lib/carousel-match.js";
import { instagramShortcode, normalizePageUrl } from "../lib/page-address.js";
import { post } from "./app-link.js";
import { isActive } from "./app-state.js";
import { shareSession } from "./ig-jobs.js";
import { isPageHostUrl, offerAddress } from "./page-offers.js";

export async function queueSlide(url, slide) {
  const code = instagramShortcode(url);
  if (!code) return false;
  await shareSession();
  const { data } = await post("/ig/post", { id: code }, { timeout: 60000 });
  const items = data?.items;
  const index = findSlide(items, slide);
  if (index < 0) return false;
  const queued = await post("/ig/queue", { url: items[index].media_url, post: code });
  return queued.data?.queued === true;
}

async function profile({ username, action, picUrl }) {
  if (!username) return { ok: false };
  await shareSession();
  if (action === "pic") {
    const { data } = await post("/ig/profile", { username }, { timeout: 45000 });
    const url = data?.header?.profile_pic_url || picUrl;
    if (!url) return { ok: false };
    const queued = await post("/ig/queue", { url, user: username });
    return { ok: queued.data?.queued === true };
  }
  if (action !== "recent" && action !== "all") return { ok: false };
  const { ok, data } = await post("/ig/archive", { username, action }, { timeout: 60000 });
  return { ok: ok && data !== null && !data.error };
}

async function pageThumb(message) {
  const body = { url: message.pageUrl, square: message.square === true, private: message.private === true };
  if (message.data) body.data = message.data;
  if (message.thumbUrl) body.thumb_url = message.thumbUrl;
  if (message.alias) body.alias = message.alias;
  const { data } = await post("/ig/pagethumb", body);
  return { ok: data?.ok === true };
}

async function capture({ url, media }) {
  const { data } = await post("/ig/capture", { url, media });
  return { ok: data?.ok === true };
}

async function profileMeta({ payload }) {
  if (isActive() && payload) await post("/ig/profilemeta", payload);
}

/** The page keeps its data until this says `ok`; `waiting` means the app is not there yet. */
async function pageJson({ json }) {
  if (!isActive()) return { ok: false, waiting: true };
  if (!json) return { ok: false };
  const { data } = await post("/ig/json", { json });
  return { ok: data?.ok === true, reels: data?.reels || 0 };
}

const appReady = async () => ({ ok: isActive() });

async function feedItem({ url }, sender) {
  if (!isActive() || !isPageHostUrl(url)) return;
  await offerAddress(normalizePageUrl(url), sender.tab);
}

export const instagramHandlers = {
  "ig-profile": profile,
  "ig-page-thumb": pageThumb,
  "ig-capture": capture,
  "ig-profile-meta": profileMeta,
  "ig-json": pageJson,
  "ig-ready": appReady,
  "ig-feed-item": feedItem,
};
