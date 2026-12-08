import {
  DASH_TYPES, FALLBACK_MEDIA_EXTS, FALLBACK_MEDIA_TYPES, HLS_TYPES, IMAGE_EXTS,
  MIN_IMAGE_BYTES, SMOOTH_TYPES, SNIFF_MAX_BYTES, SNIFF_MIN_BYTES,
} from "./defaults.js";
import { dispositionFileName, headerValue, mimeOf, resourceLength } from "./headers.js";
import { extensionOf, extensionOfUrl, hostInList, normalizeExtList, parseWebUrl } from "./urls.js";

const SEGMENT_NAME = /(?:^|[^a-z])(?:segment|chunk|frag(?:ment)?)[-_]?\d+/i;

export const isPlaylistType = mime =>
  HLS_TYPES.includes(mime) || DASH_TYPES.includes(mime) || SMOOTH_TYPES.includes(mime);

export function isSegmentPath(path) {
  return /\.(ts|m4s)$/i.test(path) || SEGMENT_NAME.test(path);
}

export function methodAllowed(method, host, matchingHosts) {
  return method === "GET" || hostInList(host, matchingHosts);
}

// Raw bytes under a numbered path are usually segments, but some CDNs serve playlists like this too.
const looksNumbered = (path, mime) =>
  (mime === "video/mp2t" || mime === "application/octet-stream") && /\d/.test(path);

function matchReason(url, mime, headers, config) {
  const pathExt = extensionOfUrl(url.href);
  const mediaExts = normalizeExtList(config.requestFileExts?.length ? config.requestFileExts : FALLBACK_MEDIA_EXTS);
  if (pathExt && mediaExts.has(pathExt)) return "media-extension";

  const address = url.href.toLowerCase();
  if ((config.urlPatterns || []).some(p => p && address.includes(String(p).toLowerCase()))) return "url-pattern";

  const types = config.mediaTypes?.length ? config.mediaTypes : FALLBACK_MEDIA_TYPES;
  if (mime && types.some(type => mime.startsWith(String(type).toLowerCase()))) return "media-type";

  const downloadExts = normalizeExtList(config.fileExts);
  const attached = extensionOf(dispositionFileName(headerValue(headers, "content-disposition")));
  if (downloadExts.has(pathExt) || downloadExts.has(attached)) return "download-extension";

  if (hostInList(url.hostname, config.matchingHosts)) return "matching-host";
  return null;
}

function worthSniffing(method, status, mime, length) {
  if (method !== "GET" || (status !== 200 && status !== 206)) return false;
  const vague = mime === "" || mime.startsWith("image/") || mime === "text/plain" ||
    mime === "application/octet-stream" || mime === "binary/octet-stream";
  return vague && (length === null || (length >= SNIFF_MIN_BYTES && length <= SNIFF_MAX_BYTES));
}

/**
 * Decides what to do with one response.
 * Returns { report, sniff, reason }: `sniff` asks for a look at the first bytes.
 */
export function judgeResponse({ url, method, status, headers }, config) {
  const no = reason => ({ report: false, sniff: false, reason });
  const parsed = parseWebUrl(url);
  if (!parsed) return no("not-web");
  if (!methodAllowed(method, parsed.hostname, config.matchingHosts)) return no("method");
  if (status < 200 || status >= 300) return no("status");
  if (hostInList(parsed.hostname, config.blockedHosts)) return no("blocked-host");

  const mime = mimeOf(headers);
  if (isPlaylistType(mime)) return { report: true, sniff: false, reason: "playlist" };
  const playlistPath = /\.(m3u8|mpd)$/i.test(parsed.pathname);
  if (!playlistPath && isSegmentPath(parsed.pathname)) return no("segment");

  const length = resourceLength(headers, status);
  if (!playlistPath && looksNumbered(parsed.pathname, mime)) {
    return { report: false, sniff: worthSniffing(method, status, mime, length), reason: "segment" };
  }
  let reason = matchReason(parsed, mime, headers, config);
  const image = mime.startsWith("image/") || IMAGE_EXTS.includes(extensionOfUrl(parsed.href));
  if (reason && image && length !== null && length < MIN_IMAGE_BYTES) reason = null;
  if (reason) return { report: true, sniff: false, reason };
  return { report: false, sniff: worthSniffing(method, status, mime, length), reason: "unmatched" };
}

/** Looks at the start of a body for a playlist served under the wrong type. */
export function sniffPlaylist(text) {
  const head = String(text || "").replace(/^\uFEFF/, "").trimStart();
  if (head.startsWith("#EXTM3U")) return "hls";
  return /<MPD[\s/>]/.test(head) ? "dash" : null;
}
