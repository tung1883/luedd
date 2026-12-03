export const APP_ORIGIN = "http://127.0.0.1:8597";

export const FALLBACK_MEDIA_EXTS = [
  "m3u8", "mpd", "mp4", "m4v", "webm", "mkv", "mov", "avi", "flv", "f4v",
  "mp3", "m4a", "aac", "ogg", "opus", "flac", "wav",
];

export const FALLBACK_MEDIA_TYPES = ["video/", "audio/"];

export const HLS_TYPES = [
  "application/vnd.apple.mpegurl", "application/x-mpegurl", "application/mpegurl",
  "audio/mpegurl", "audio/x-mpegurl",
];

export const DASH_TYPES = ["application/dash+xml"];
export const SMOOTH_TYPES = ["application/vnd.ms-sstr+xml"];

export const VIDEO_EXTS = ["mp4", "m4v", "webm", "mkv", "mov", "avi", "flv", "f4v", "wmv", "3gp", "mpg", "mpeg", "ts"];
export const AUDIO_EXTS = ["mp3", "m4a", "aac", "ogg", "oga", "opus", "flac", "wav", "wma"];
export const IMAGE_EXTS = ["jpg", "jpeg", "png", "gif", "webp", "bmp", "svg", "avif", "ico", "tif", "tiff"];
export const DOCUMENT_EXTS = ["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "txt", "epub", "csv"];

export const MIN_IMAGE_BYTES = 20000;
export const SNIFF_MIN_BYTES = 7;
export const SNIFF_MAX_BYTES = 256 * 1024;
export const SNIFF_READ_BYTES = 512;

export const LIST_LIMIT = 300;
export const UNCONFIRMED_LIMIT = 200;
export const RESEND_PER_SYNC = 5;
export const TAB_MEDIA_LIMIT = 30;
