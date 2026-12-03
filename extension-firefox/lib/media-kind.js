import { AUDIO_EXTS, DASH_TYPES, DOCUMENT_EXTS, HLS_TYPES, IMAGE_EXTS, SMOOTH_TYPES, VIDEO_EXTS } from "./defaults.js";
import { extensionOfUrl } from "./urls.js";

/** Fine-grained type: hls, dash, video, audio, image, document or other. */
export function detailedType(url, mime = "") {
  const type = String(mime || "").split(";")[0].trim().toLowerCase();
  if (HLS_TYPES.includes(type)) return "hls";
  if (DASH_TYPES.includes(type) || SMOOTH_TYPES.includes(type)) return "dash";
  if (type.startsWith("image/")) return "image";
  if (type.startsWith("video/")) return "video";
  if (type.startsWith("audio/")) return "audio";
  if (type === "application/pdf") return "document";

  const ext = extensionOfUrl(url);
  if (ext === "m3u8") return "hls";
  if (ext === "mpd" || ext === "ism") return "dash";
  if (VIDEO_EXTS.includes(ext)) return "video";
  if (AUDIO_EXTS.includes(ext)) return "audio";
  if (IMAGE_EXTS.includes(ext)) return "image";
  if (DOCUMENT_EXTS.includes(ext)) return "document";
  return "other";
}

/** Kind used by the on-page button: stream, video, audio, image or other. */
export function barKind(url, mime = "") {
  const type = detailedType(url, mime);
  if (type === "hls" || type === "dash") return "stream";
  return type === "document" ? "other" : type;
}

/** Type of a list entry for the popup filter; the app's `kind` wins over guessing. */
export function listType(item) {
  const kind = item.kind;
  if (kind === "doc") return "document";
  if (["hls", "dash", "video", "audio", "image", "document"].includes(kind)) return kind;
  if (kind) return "other";
  if (item.isImage) return "image";
  return detailedType(item.url);
}
