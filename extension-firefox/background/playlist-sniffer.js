import { BoundedMap } from "../lib/bounded.js";
import { DASH_TYPES, HLS_TYPES, SNIFF_READ_BYTES } from "../lib/defaults.js";
import { withHeader } from "../lib/headers.js";
import { sniffPlaylist } from "../lib/request-rules.js";
import { isActive } from "./app-state.js";
import { log } from "./log.js";
import { reportMedia } from "./media-report.js";

// Finds playlists served as images, text or raw bytes.
const MAX_RUNNING = 2;
const MAX_QUEUED = 100;
const TIME_LIMIT = 5000;

const looked = new BoundedMap(2000);
const queue = [];
let running = 0;

async function readHead(url) {
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), TIME_LIMIT);
  try {
    const response = await fetch(url, {
      credentials: "include",
      headers: { Range: `bytes=0-${SNIFF_READ_BYTES - 1}` },
      signal: abort.signal,
    });
    if (!response.ok || !response.body) return "";
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let text = "";
    let read = 0;
    // the server may ignore the range, so stop reading ourselves
    while (read < SNIFF_READ_BYTES) {
      const { done, value } = await reader.read();
      if (done) break;
      const part = value.subarray(0, SNIFF_READ_BYTES - read);
      read += part.length;
      text += decoder.decode(part, { stream: true });
    }
    reader.cancel().catch(() => {});
    return text;
  } finally {
    clearTimeout(timer);
  }
}

async function inspect(candidate) {
  const found = sniffPlaylist(await readHead(candidate.url));
  if (!found) return;
  const type = found === "hls" ? HLS_TYPES[0] : DASH_TYPES[0];
  // report it under its real type so the app and the lists treat it as a stream
  await reportMedia({ ...candidate, responseHeaders: withHeader(candidate.responseHeaders, "Content-Type", type) });
}

function pump() {
  while (running < MAX_RUNNING && queue.length) {
    const candidate = queue.shift();
    if (!isActive()) continue;
    running++;
    inspect(candidate)
      .catch(error => log.debug("sniff failed", error?.message))
      .finally(() => { running--; pump(); });
  }
}

export function considerForSniffing(candidate) {
  if (looked.has(candidate.url)) return;
  looked.set(candidate.url, true);
  queue.push(candidate);
  if (queue.length > MAX_QUEUED) looked.delete(queue.shift().url);
  pump();
}
