
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::Method;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tower_http::cors::{Any, CorsLayer};

use luedd_core::backend::instagram::{InstagramBackend, ProfileHeader};
use luedd_core::backend::{DownloadBackend, YtdlpBackend};
use luedd_core::ig_library::{ArchiveJob, ArchiveState, IgCaught, IgLibraryStore, UNRESOLVED};
use luedd_core::jobs::DownloadKind;
use luedd_core::yt_library::{YtCaught, YtLibraryStore, YtResolve};
use luedd_core::queue::{DownloadEntry, DownloadManager, DownloadStore, SettingsStore};
use luedd_net::{HttpClient, RequestContext};

pub struct ServerConfig {
    pub settings: Arc<SettingsStore>,
    /// Opaque build marker surfaced on `/sync` so you can tell which binary a
    /// running instance is (helps catch "the fix didn't take" = stale process).
    pub build_id: String,
    pub on_new_detection: Option<tokio::sync::mpsc::UnboundedSender<VideoListItem>>,
    /// Fired when a second app instance pings `/focus-main` asking the running
    /// instance to surface its main window.
    pub on_focus_request: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    /// Where to cache the last Instagram `sessionid` cookie so it survives a
    /// restart (the extension only re-pushes it once it reconnects). `None`
    /// disables the on-disk cache.
    pub ig_cookie_cache: Option<std::path::PathBuf>,
    /// Where the Lüdd-JSON source library lives. `None` keeps it in the OS temp dir.
    pub json_library_path: Option<std::path::PathBuf>,
    /// Fired with a JSON URL when the browser extension asks to review it, so the
    /// app can open the Lüdd-JSON viewer on it.
    pub on_json_open: Option<tokio::sync::mpsc::UnboundedSender<String>>,
}

#[derive(Debug, Clone)]
struct DetectedMedia {
    id: String,
    url: String,
    tab_url: Option<String>,
    page_title: Option<String>,
    page_url: Option<String>,
    request_headers: HashMap<String, Vec<String>>,
    cookie: Option<String>,
    user_agent: Option<String>,
    /// Whether this detection is an image (from the response Content-Type the
    /// extension captured, or the URL extension). Drives the inline thumbnail.
    is_image: bool,
    /// A page-URL detection (a yt-dlp watch page). Its URL has no media
    /// extension, so the panel's type filter must be told it's a video.
    is_page: bool,
    /// Panel `kind` derived from the response Content-Type at detect time
    /// (`hls` / `video` / `audio` / …). Lets an extensionless stream URL show
    /// the right icon. `None` = let the panel guess from the URL.
    kind_hint: Option<String>,
    /// Human provider name ("Lüdd", "yt-dlp", …) — a cheap guess made when the
    /// detection is recorded, for the panel's group-by / filter-by-provider.
    provider: String,
}

/// A generated thumbnail plus how the client should render it.
type Preview = (String, &'static str); // (data URL, kind: "image" | "video" | "pdf")

struct AppState {
    store: Arc<DownloadStore>,
    manager: Arc<DownloadManager>,
    registry: Arc<luedd_core::backend::BackendRegistry>,
    /// The concrete Instagram backend — the `/ig/*` viewer endpoints call its
    /// read-only metadata methods directly (not through the `DownloadBackend` trait).
    instagram: Arc<InstagramBackend>,
    /// Persistent index of caught Instagram accounts (survives restarts).
    ig_library: Arc<IgLibraryStore>,
    /// The concrete yt-dlp backend — the `/yt/*` viewer endpoints call
    /// `probe_meta` / `probe_qualities` directly.
    ytdlp: Arc<YtdlpBackend>,
    /// Persistent index of caught yt-dlp channels (survives restarts).
    yt_library: Arc<YtLibraryStore>,
    /// Set while the background `-J` resolver is walking the unresolved bucket,
    /// so overlapping `/yt/channels` calls don't double-spawn it.
    yt_resolving: AtomicBool,
    /// Lowercase usernames whose profile-archive walker is currently running,
    /// so a second kick doesn't spawn a duplicate walk.
    /// Lowercase username -> the epoch of the walker that currently owns it.
    /// A newer kick's walker takes ownership; the older one sees the changed
    /// epoch and bails without touching the job.
    ig_archiving: Mutex<std::collections::HashMap<String, u64>>,
    /// Bumped by every archive kick. A walker captures the value at spawn and
    /// bails when it changes, so a stale walker can't touch a restarted job.
    ig_archive_epoch: AtomicU64,
    /// Instagram `sessionid` cookies seen this run (or restored from the cache),
    /// newest first. The `/ig/*` endpoints have no per-request cookie of their
    /// own — they try these in order and promote whichever one works, so any
    /// number of signed-in browsers can contribute a session.
    ig_cookies: Mutex<Vec<String>>,
    /// Private account -> the session that was able to see it (in memory only).
    ig_access: Mutex<HashMap<String, String>>,
    /// Latest browser `Cookie` header the extension sent per host (and per
    /// registrable domain). Luedd-JSON forwards it when it fetches a JSON that
    /// needs a login and when it downloads that JSON's assets.
    host_cookies: Mutex<HashMap<String, String>>,
    /// A JSON URL the browser extension asked the app to review (`/json/open`);
    /// the main window picks it up from `/json/pending`.
    pending_json: Mutex<Option<String>>,
    docs: Mutex<HashMap<String, DocSession>>,
    next_doc_id: AtomicU64,
    /// JSON sources caught / scanned (the Lüdd-JSON viewer's home).
    json_library: luedd_core::json_library::JsonLibraryStore,
    config: ServerConfig,
    detected: Mutex<Vec<DetectedMedia>>,
    next_id: AtomicU64,
    /// url -> resolved preview (None = tried, nothing to show). Previews are
    /// expensive (an HTTP fetch or an ffmpeg spawn) and the client re-polls, so
    /// every result is memoised, successes and failures alike.
    preview_cache: Mutex<HashMap<String, Option<Preview>>>,
    /// Images the browser extension handed over for a page URL: the fallback
    /// when IG's own APIs can't produce a thumbnail.
    page_thumbs: Mutex<HashMap<String, Preview>>,
    /// url -> quality variants, memoised like previews (probing re-fetches the
    /// playlist each time otherwise).
    quality_cache: Mutex<HashMap<String, Vec<luedd_media::quality::QualityOption>>>,
    /// Caps concurrent ffmpeg thumbnail jobs so a page full of video detections
    /// can't fork-bomb the machine.
    ffmpeg_slots: Arc<tokio::sync::Semaphore>,
    /// IG CDN image bytes, keyed by source URL. IG CDN URLs are content-addressed
    /// (immutable), so scrolling a grid re-uses these instead of re-fetching
    /// through the (busy) download client. Bounded ~256 entries.
    ig_img_cache: Mutex<HashMap<String, (Bytes, String)>>,
}

#[derive(Debug, Serialize)]
struct SyncResponse {
    enabled: bool,
    #[serde(rename = "fileExts")]
    file_exts: Vec<String>,
    #[serde(rename = "blockedHosts")]
    blocked_hosts: Vec<String>,
    #[serde(rename = "tabsWatcher")]
    tabs_watcher: Vec<String>,
    #[serde(rename = "videoList")]
    video_list: Vec<VideoListItem>,
    #[serde(rename = "requestFileExts")]
    request_file_exts: Vec<String>,
    #[serde(rename = "matchingHosts")]
    matching_hosts: Vec<String>,
    #[serde(rename = "mediaTypes")]
    media_types: Vec<String>,
    /// Hosts whose *page* URL the extension should offer as a detection
    /// (yt-dlp watch pages etc). Populated only on `/sync`.
    #[serde(rename = "pageHosts")]
    page_hosts: Vec<String>,
    #[serde(rename = "serverBuild")]
    server_build: String,
    /// Human-facing provider labels for every installed backend (so the panel
    /// lists a provider even when it has 0 links). Populated only on `/sync`.
    #[serde(rename = "providers")]
    providers: Vec<String>,
    #[serde(rename = "newDetection", skip_serializing_if = "Option::is_none")]
    new_detection: Option<VideoListItem>,
    #[serde(rename = "vidQueued", skip_serializing_if = "Option::is_none")]
    vid_queued: Option<bool>,
    /// A profile download is waiting for the browser to scroll this Instagram
    /// profile (so its posts load and get captured). Populated only on `/sync`.
    #[serde(rename = "igScroll", skip_serializing_if = "Option::is_none")]
    ig_scroll: Option<String>,
    /// Instagram pages a running download needs loaded in the browser so they get
    /// captured. Populated only on `/sync`.
    #[serde(rename = "igCapture", skip_serializing_if = "Vec::is_empty")]
    ig_capture: Vec<String>,
    #[serde(rename = "qualityVariants", skip_serializing_if = "Option::is_none")]
    quality_variants: Option<Vec<luedd_media::quality::QualityOption>>,
    /// Why a `/probe-quality` failed, shown in the quality menu.
    #[serde(rename = "qualityError", skip_serializing_if = "Option::is_none")]
    quality_error: Option<luedd_core::backend::ProbeFailure>,
    #[serde(rename = "previewDataUrl", skip_serializing_if = "Option::is_none")]
    preview_data_url: Option<String>,
    #[serde(rename = "previewKind", skip_serializing_if = "Option::is_none")]
    preview_kind: Option<String>,
    /// Why a `/preview` produced nothing — surfaced in the panel so an
    /// undecodable / blocked source isn't just a silent missing thumbnail.
    #[serde(rename = "previewError", skip_serializing_if = "Option::is_none")]
    preview_error: Option<String>,
}

#[derive(Debug, Serialize, Clone)]
pub struct VideoListItem {
    id: String,
    text: String,
    info: String,
    url: String,
    #[serde(rename = "pageUrl")]
    page_url: Option<String>,
    #[serde(rename = "isImage")]
    is_image: bool,
    /// Coarse media kind for the panel's type filter ("video" for page
    /// detections); `None` = let the client infer it from the URL.
    #[serde(rename = "kind", skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(rename = "provider")]
    provider: String,
}

const DEFAULT_MEDIA_EXTS: &[&str] = &[
    ".M3U8", ".MPD", ".MP4", ".M4V", ".M4A", ".WEBM", ".MKV", ".MOV", ".AVI", ".FLV", ".TS", ".MP3", ".AAC", ".WAV",
    ".OGG", ".FLAC", ".PDF", ".JPG", ".JPEG", ".PNG", ".GIF", ".WEBP", ".BMP", ".SVG",
];

const DEFAULT_MEDIA_TYPES: &[&str] = &[
    "video/",
    "audio/",
    "application/vnd.apple.mpegurl",
    "application/x-mpegurl",
    "application/dash+xml",
    "application/vnd.ms-sstr+xml",
    "application/pdf",
    "image/",
];

/// Hosts that only ever serve UI chrome / thumbnails / avatars — never a real
/// download. Filtered out of detections so the panel isn't flooded (e.g. a
/// YouTube playlist auto-advancing spews a `hqdefault.jpg` per video).
const DEFAULT_BLOCKED_HOSTS: &[&str] = &[
    "ytimg.com",
    "ggpht.com",
    "gstatic.com",
    "googleusercontent.com",
    "google-analytics.com",
    "googletagmanager.com",
    "doubleclick.net",
    "googlesyndication.com",
    "fonts.googleapis.com",
    "cdn.jsdelivr.net",
];

/// Whether the browser extension should keep feeding detections. Toggled from
/// the detection window (`POST /monitoring`); the extension reads it off every
/// sync response and stops sending when it's false.
static MONITORING: AtomicBool = AtomicBool::new(true);

fn default_sync_response(video_list: Vec<VideoListItem>) -> SyncResponse {
    sync_response(video_list, None)
}

fn sync_response(video_list: Vec<VideoListItem>, new_detection: Option<VideoListItem>) -> SyncResponse {
    SyncResponse {
        enabled: MONITORING.load(Ordering::Relaxed),
        file_exts: Vec::new(),
        blocked_hosts: DEFAULT_BLOCKED_HOSTS.iter().map(|s| s.to_string()).collect(),
        tabs_watcher: Vec::new(),
        video_list,
        request_file_exts: DEFAULT_MEDIA_EXTS.iter().map(|s| s.to_string()).collect(),
        matching_hosts: Vec::new(),
        media_types: DEFAULT_MEDIA_TYPES.iter().map(|s| s.to_string()).collect(),
        page_hosts: Vec::new(),
        server_build: String::new(),
        providers: Vec::new(),
        new_detection,
        vid_queued: None,
        ig_scroll: None,
        ig_capture: Vec::new(),
        quality_variants: None,
        quality_error: None,
        preview_data_url: None,
        preview_kind: None,
        preview_error: None,
    }
}

#[derive(Debug, Deserialize)]
struct DownloadRequest {
    url: String,
    filename: Option<String>,
    #[serde(rename = "mimeType")]
    #[allow(dead_code)]
    mime_type: Option<String>,
    #[serde(default, rename = "requestHeaders")]
    request_headers: HashMap<String, Vec<String>>,
    cookie: Option<String>,
    #[serde(rename = "userAgent")]
    user_agent: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MediaRequest {
    url: String,
    file: Option<String>,
    #[serde(rename = "tabUrl")]
    tab_url: Option<String>,
    #[serde(default, rename = "requestHeaders")]
    request_headers: HashMap<String, Vec<String>>,
    #[serde(default, rename = "responseHeaders")]
    response_headers: HashMap<String, Vec<String>>,
    cookie: Option<String>,
    #[serde(rename = "userAgent")]
    user_agent: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PreviewRequest {
    vid: String,
}

#[derive(Debug, Deserialize)]
struct VidRequest {
    vid: String,
    #[serde(default)]
    quality: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProbeQualityRequest {
    vid: String,
}

#[allow(clippy::too_many_arguments)]
pub async fn serve(
    store: Arc<DownloadStore>,
    manager: Arc<DownloadManager>,
    registry: Arc<luedd_core::backend::BackendRegistry>,
    instagram: Arc<InstagramBackend>,
    ig_library: Arc<IgLibraryStore>,
    ytdlp: Arc<YtdlpBackend>,
    yt_library: Arc<YtLibraryStore>,
    config: ServerConfig,
    listener: std::net::TcpListener,
) -> anyhow::Result<()> {
    // Restore the cookie pool from last run's cache, if any (JSON array; a bare
    // single-line cookie from the old format is still accepted).
    let seeded_cookies: Vec<String> = match &config.ig_cookie_cache {
        Some(p) => tokio::fs::read_to_string(p)
            .await
            .ok()
            .map(|s| {
                serde_json::from_str::<Vec<String>>(&s)
                    .unwrap_or_else(|_| s.lines().map(str::to_string).collect())
            })
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.trim().to_string())
            .filter(|c| c.contains("sessionid="))
            .collect(),
        None => Vec::new(),
    };

    let json_library_path = config
        .json_library_path
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("luedd-json_library.json"));
    let json_library = luedd_core::json_library::JsonLibraryStore::open(json_library_path).await?;

    let state = Arc::new(AppState {
        store,
        manager,
        registry,
        instagram,
        ig_library,
        ytdlp,
        yt_library,
        yt_resolving: AtomicBool::new(false),
        ig_archiving: Mutex::new(std::collections::HashMap::new()),
        ig_archive_epoch: AtomicU64::new(1),
        ig_cookies: Mutex::new(seeded_cookies),
        ig_access: Mutex::new(HashMap::new()),
        host_cookies: Mutex::new(HashMap::new()),
        pending_json: Mutex::new(None),
        docs: Mutex::new(HashMap::new()),
        next_doc_id: AtomicU64::new(1),
        json_library,
        config,
        detected: Mutex::new(Vec::new()),
        next_id: AtomicU64::new(1),
        preview_cache: Mutex::new(HashMap::new()),
        page_thumbs: Mutex::new(HashMap::new()),
        quality_cache: Mutex::new(HashMap::new()),
        ffmpeg_slots: Arc::new(tokio::sync::Semaphore::new(6)),
        ig_img_cache: Mutex::new(HashMap::new()),
    });

    let cors = CorsLayer::new()
        .allow_methods([Method::GET, Method::POST])
        .allow_origin(Any)
        .allow_headers(Any);

    let app = Router::new()
        .route("/sync", get(sync))
        .route("/download", post(download))
        .route("/media", post(media))
        .route("/page", post(page))
        .route("/tab-update", post(ignored))
        .route("/vid", post(vid))
        .route("/probe-quality", post(probe_quality))
        .route("/preview", post(preview))
        .route("/clear", post(clear))
        .route("/monitoring", post(set_monitoring))
        .route("/focus-main", get(focus_main))
        .route("/ig/profiles", get(ig_profiles))
        .route("/ig/profile", post(ig_profile))
        .route("/ig/posts", post(ig_posts))
        .route("/ig/highlights", post(ig_highlights))
        .route("/ig/story", post(ig_story))
        .route("/ig/highlight", post(ig_highlight))
        .route("/ig/post", post(ig_post))
        .route("/ig/queue", post(ig_queue))
        .route("/ig/pagethumb", post(ig_page_thumb))
        .route("/ig/capture", post(ig_capture))
        .route("/ig/json", post(ig_json))
        .route("/ig/profilemeta", post(ig_profile_meta))
        .route("/ig/archive", post(ig_archive))
        .route("/ig/archive-state", get(ig_archive_state))
        .route("/ig/downloaded", get(ig_downloaded))
        .route("/ig/file", get(ig_file))
        .route("/ig/cookie", post(ig_cookie))
        .route("/ig/img", get(ig_img))
        .route("/yt/channels", get(yt_channels))
        .route("/yt/channel", post(yt_channel))
        .route("/yt/video", post(yt_video))
        .route("/yt/queue", post(yt_queue))
        .route("/library/counts", get(library_counts))
        .route("/json/scan", post(json_scan))
        .route("/json/queue", post(json_queue))
        .route("/json/open", post(json_open))
        .route("/json/pending", get(json_pending))
        .route("/json/library", get(json_library_list))
        .route("/json/catch", post(json_catch))
        .route("/json/forget", post(json_forget))
        .route("/docs/begin", post(docs_begin))
        .route("/docs/page", post(docs_page))
        .route("/docs/finish", post(docs_finish))
        .route("/docs/file", post(docs_file))
        .route("/docs/abort", post(docs_abort))
        // page images / whole PDFs arrive base64-encoded in one request
        .layer(axum::extract::DefaultBodyLimit::max(256 * 1024 * 1024))
        .layer(cors)
        .with_state(state);

    tracing::info!(addr = ?listener.local_addr().ok(), "luedd-ipc server listening");
    listener.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(listener)?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn to_video_list_item(
    id: &str,
    url: &str,
    tab_url: Option<&str>,
    page_title: Option<&str>,
    page_url: Option<&str>,
    is_image: bool,
    is_page: bool,
    provider: &str,
    kind: Option<&str>,
) -> VideoListItem {
    let text = if is_page {
        page_label(url, page_title, provider)
    } else {
        tab_url.or(page_title).unwrap_or(url).to_string()
    };
    // For a page detection the secondary line is just the site — a URL-derived
    // "filename" like "watch" is noise (and misread as the title before the real
    // <title> settles).
    let info = if is_page {
        page_title.map(str::to_string).unwrap_or_default()
    } else {
        luedd_core::naming::suggest_filename(page_title, url, None)
    };
    VideoListItem {
        id: id.to_string(),
        text,
        info,
        url: url.to_string(),
        page_url: page_url.map(str::to_string),
        is_image,
        kind: kind
            .filter(|k| !k.is_empty())
            .map(str::to_string)
            .or_else(|| is_page.then(|| "video".to_string())),
        provider: provider.to_string(),
    }
}

/// Panel item `kind` ("video" / "hls" / "dash" / "audio" / "image" / "doc")
/// from a response Content-Type — so a stream URL with no file extension
/// (`…/api/stream?t=…` served as `application/vnd.apple.mpegurl`) still shows a
/// video icon and sorts under the right type filter.
fn kind_from_content_type(ct: Option<&str>) -> Option<&'static str> {
    let ct = ct?.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    Some(match ct.as_str() {
        _ if ct.starts_with("image/") => "image",
        _ if ct.contains("mpegurl") => "hls",
        _ if ct.contains("dash+xml") || ct.contains("ms-sstr+xml") => "dash",
        _ if ct.starts_with("video/") => "video",
        _ if ct.starts_with("audio/") => "audio",
        _ if ct.contains("pdf") => "doc",
        _ => return None,
    })
}

/// A friendly one-line label for a *page* detection (a yt-dlp watch page, an
/// Instagram post…), derived from the URL — the raw URL is still on the row's
/// detail view.
fn page_label(url: &str, page_title: Option<&str>, provider: &str) -> String {
    if provider == "Lüdd-Insta" {
        if let Some(rest) = url.split("instagram.com/").nth(1) {
            let segs: Vec<&str> = rest.split(['/', '?', '#']).filter(|s| !s.is_empty()).collect();
            match segs.as_slice() {
                ["p", code, ..] => return format!("Post · {code}"),
                ["reel" | "reels", code, ..] => return format!("Reel · {code}"),
                ["tv", code, ..] => return format!("IGTV · {code}"),
                ["stories", "highlights", ..] => return "Highlight".to_string(),
                ["stories", user, ..] => return format!("@{user} · story"),
                [user] => return format!("@{user}"),
                _ => {}
            }
        }
    }
    // Other page hosts (yt-dlp): the page title if the extension captured one,
    // trimmed of the site-name suffix; otherwise the URL.
    if let Some(t) = page_title.map(str::trim).filter(|s| !s.is_empty()) {
        for sep in [" - YouTube", " | ", " • ", " - "] {
            if let Some((head, _)) = t.split_once(sep) {
                if head.len() >= 4 {
                    return head.to_string();
                }
            }
        }
        return t.to_string();
    }
    url.to_string()
}

/// First value for a header name (case-insensitive) from an extension-captured
/// header dict.
fn first_header<'a>(headers: &'a HashMap<String, Vec<String>>, name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.first())
        .map(String::as_str)
}

const IMAGE_URL_EXTS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp", "svg", "avif"];

fn url_looks_like_image(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    IMAGE_URL_EXTS.contains(&ext.as_str())
}

fn looks_like_image(content_type: Option<&str>, url: &str) -> bool {
    content_type.map(|ct| ct.trim().to_ascii_lowercase().starts_with("image/")).unwrap_or(false)
        || url_looks_like_image(url)
}

async fn video_list(state: &AppState) -> Vec<VideoListItem> {
    state
        .detected
        .lock()
        .await
        .iter()
        .map(|m| {
            to_video_list_item(
                &m.id,
                &m.url,
                m.tab_url.as_deref(),
                m.page_title.as_deref(),
                m.page_url.as_deref(),
                m.is_image,
                m.is_page,
                &m.provider,
                m.kind_hint.as_deref(),
            )
        })
        .collect()
}

async fn sync(State(state): State<Arc<AppState>>) -> Json<SyncResponse> {
    let mut resp = default_sync_response(video_list(&state).await);
    resp.page_hosts = state.registry.page_hosts();
    resp.server_build = state.config.build_id.clone();
    resp.providers = state.registry.provider_labels();
    luedd_core::backend::instagram::note_extension_seen();
    resp.ig_scroll = luedd_core::backend::instagram::scroll_request();
    resp.ig_capture = luedd_core::backend::instagram::capture_requests();
    Json(resp)
}

#[derive(Debug, Deserialize)]
struct PageRequest {
    url: String,
    title: Option<String>,
    cookie: Option<String>,
}

/// Mirror the extension's `canonicalPageUrl`: drop the fragment, strip tracking
/// / view-state query params (`img_index`, `igsh`, `utm_*`…), trim a trailing
/// slash — so the same post/profile isn't recorded once per URL variant.
/// Identity params like YouTube's `v` are kept.
fn canonical_page_url(raw: &str) -> String {
    let no_frag = raw.split('#').next().unwrap_or(raw);
    let (base, query) = match no_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (no_frag, None),
    };
    let base = base.strip_suffix('/').unwrap_or(base);
    let kept: Vec<&str> = query
        .map(|q| {
            q.split('&')
                .filter(|p| {
                    let k = p.split('=').next().unwrap_or(p).to_ascii_lowercase();
                    !k.starts_with("utm_")
                        && !k.starts_with("__")
                        && !matches!(
                            k.as_str(),
                            "img_index" | "igsh" | "igshid" | "hl" | "si" | "feature"
                                | "fbclid" | "ref_src" | "ref_url" | "source" | "_r"
                        )
                })
                .filter(|p| !p.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if kept.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

/// The extension saw the user land on a page whose host a backend claims
/// (a yt-dlp watch page, an Instagram post…). Record it as a detection so it
/// shows in the panel; `/vid` then routes it to the right backend.
async fn page(State(state): State<Arc<AppState>>, body: Bytes) -> Json<SyncResponse> {
    if !MONITORING.load(Ordering::Relaxed) {
        return Json(default_sync_response(video_list(&state).await));
    }
    let mut new_item = None;
    if let Ok(req) = serde_json::from_slice::<PageRequest>(&body) {
        let url = canonical_page_url(&req.url);
        if let Some(c) = &req.cookie {
            state.remember_host_cookie(&url, c).await;
        }
        if std::env::var("IG_DEBUG").is_ok() {
            eprintln!("[/page] url={url} title={:?} cookie={}", req.title, req.cookie.is_some());
        }
        let cfg = state.config.settings.get().await.backends;
        let provider = luedd_core::backend::provider_label(state.registry.quick_id(&url, &cfg)).to_string();
        if provider == "Lüdd-Insta" {
            record_ig_catch(&state, &url, req.cookie.as_deref()).await;
        } else if provider == "yt-dlp" {
            record_yt_catch(&state, &url, req.title.clone()).await;
        }
        new_item = ensure_page_detection(&state, &url, req.title, req.cookie).await;
        if let Some(it) = &new_item {
            tracing::info!(url = %url, id = %it.id, provider = %provider, "page detection from browser extension");
        }
    } else {
        tracing::warn!("malformed /page payload from extension");
        if std::env::var("IG_DEBUG").is_ok() {
            eprintln!("[/page] MALFORMED body: {}", String::from_utf8_lossy(&body).chars().take(200).collect::<String>());
        }
    }
    Json(sync_response(video_list(&state).await, new_item))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// How many browser sessions to keep in the fallback pool.
const IG_COOKIE_MAX: usize = 6;

/// The `sessionid=` value inside a cookie header, if present.
fn sessionid_of(cookie: &str) -> Option<&str> {
    cookie.split(';').map(str::trim).find_map(|kv| kv.strip_prefix("sessionid="))
}

fn push_uniq(out: &mut Vec<String>, c: &str) {
    let c = c.trim();
    if !c.is_empty() && !out.iter().any(|x| x == c) {
        out.push(c.to_string());
    }
}

impl AppState {
    /// Remember the browser cookie for the host of `url`.
    async fn remember_host_cookie(&self, url: &str, cookie: &str) {
        let cookie = cookie.trim();
        let Some(host) = host_part(url) else { return };
        if cookie.is_empty() {
            return;
        }
        let mut jar = self.host_cookies.lock().await;
        jar.insert(registrable(&host), cookie.to_string());
        jar.insert(host, cookie.to_string());
    }

    /// Cookie remembered for `url`'s host, else for its registrable domain.
    async fn cookie_for_url(&self, url: &str) -> Option<String> {
        let host = host_part(url)?;
        let jar = self.host_cookies.lock().await;
        jar.get(&host).or_else(|| jar.get(&registrable(&host))).cloned()
    }

    /// Remember an Instagram cookie at the front of the fallback pool (newest
    /// first), deduped by its `sessionid` value, and mirror the pool to the
    /// on-disk cache so it survives a restart. Logged-out cookies (no
    /// `sessionid=`) are ignored.
    async fn remember_ig_cookie(&self, cookie: &str) {
        let cookie = cookie.trim();
        let Some(sid) = sessionid_of(cookie).map(str::to_string) else { return };
        self.refresh_stale_ig_entries(cookie).await;
        let snapshot = {
            let mut pool = self.ig_cookies.lock().await;
            if pool.first().map(String::as_str) == Some(cookie) {
                return; // already the active one
            }
            pool.retain(|c| sessionid_of(c) != Some(sid.as_str()));
            pool.insert(0, cookie.to_string());
            pool.truncate(IG_COOKIE_MAX);
            pool.clone()
        };
        self.persist_ig_cookies(&snapshot).await;
    }

    /// A fresh browser session just arrived — swap it onto any queued/failed
    /// Instagram download entry still carrying an older cookie, so the
    /// scheduler's next auto-retry (which just resets status, never the
    /// baked-in `cookie` field - see `DownloadStore::retry_entry`) sends the
    /// live session instead of replaying the one that got it stuck in the
    /// first place.
    async fn refresh_stale_ig_entries(&self, cookie: &str) {
        use luedd_core::queue::DownloadStatus as S;
        let fresh = cookie.to_string();
        let pred_cookie = fresh.clone();
        let _ = self
            .store
            .update_where(
                move |e| {
                    e.backend_id == "instagram"
                        && matches!(e.status, S::Failed | S::Queued)
                        && e.cookie.as_deref() != Some(pred_cookie.as_str())
                },
                move |e| e.cookie = Some(fresh.clone()),
            )
            .await;
    }

    /// Move a cookie that just worked to the front of the pool and persist, so a
    /// fallback that succeeded becomes the default for the next call.
    async fn promote_ig_cookie(&self, cookie: &str) {
        let snapshot = {
            let mut pool = self.ig_cookies.lock().await;
            if pool.first().map(String::as_str) == Some(cookie) {
                return;
            }
            pool.retain(|c| c != cookie);
            pool.insert(0, cookie.to_string());
            pool.clone()
        };
        self.persist_ig_cookies(&snapshot).await;
    }

    async fn persist_ig_cookies(&self, pool: &[String]) {
        let Some(path) = &self.config.ig_cookie_cache else { return };
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let json = serde_json::to_vec_pretty(pool).unwrap_or_default();
        if let Err(e) = tokio::fs::write(path, json).await {
            tracing::warn!(error = %e, "failed to cache Instagram cookies");
        }
    }

    /// Ordered cookie candidates for an `/ig/*` call: the per-request one first,
    /// then every remembered browser session (newest first), then the Settings
    /// fallback.
    async fn ig_candidates(&self, per_req: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(c) = per_req {
            push_uniq(&mut out, c);
        }
        for c in self.ig_cookies.lock().await.iter() {
            push_uniq(&mut out, c);
        }
        if let Some(c) = self.config.settings.get().await.backends.instagram.session_cookie.clone() {
            push_uniq(&mut out, &c);
        }
        out
    }

    /// Best single cookie for callers that don't need fallback.
    async fn ig_cookie(&self, per_req: Option<&str>) -> Option<String> {
        self.ig_candidates(per_req).await.into_iter().next()
    }

    /// Run `f` with each cookie candidate until one returns `Ok`; the winning
    /// cookie is promoted to the front of the pool. With no candidates, `f` runs
    /// once with `None`. Returns `(winning_cookie, result)` — `result` is the
    /// last error when every candidate failed.
    async fn ig_try<T, F, Fut>(
        &self,
        per_req: Option<&str>,
        f: F,
    ) -> (Option<String>, anyhow::Result<T>)
    where
        F: FnMut(Option<String>) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<T>>,
    {
        self.ig_try_with(per_req, None, |_| true, f).await
    }

    /// Cookie to start with for `user`: the session known to see that private
    /// account, else the pool's front.
    async fn ig_cookie_for(&self, user: &str) -> Option<String> {
        let known = self.ig_access.lock().await.get(&user.to_ascii_lowercase()).cloned();
        match known {
            Some(c) => Some(c),
            None => self.ig_cookie(None).await,
        }
    }

    /// Like [`ig_try`], but an `Ok` that `accept` rejects (an empty list for a
    /// private account this session doesn't follow) also moves on to the next
    /// session. If no session is satisfying, the first `Ok` is returned. With
    /// `private_user` set, the session that was accepted is remembered for it.
    async fn ig_try_with<T, F, Fut>(
        &self,
        per_req: Option<&str>,
        private_user: Option<&str>,
        accept: impl Fn(&T) -> bool,
        mut f: F,
    ) -> (Option<String>, anyhow::Result<T>)
    where
        F: FnMut(Option<String>) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<T>>,
    {
        let mut cands = self.ig_candidates(per_req).await;
        if cands.is_empty() {
            return (None, f(None).await);
        }
        if let Some(u) = private_user {
            if let Some(known) = self.ig_access.lock().await.get(&u.to_ascii_lowercase()).cloned() {
                cands.retain(|c| *c != known);
                cands.insert(0, known);
            }
        }
        let mut last_err = None;
        let mut first_ok: Option<(String, T)> = None;
        for (i, ck) in cands.iter().enumerate() {
            match f(Some(ck.clone())).await {
                Ok(v) if !accept(&v) => {
                    if first_ok.is_none() {
                        first_ok = Some((ck.clone(), v));
                    }
                }
                Ok(v) => {
                    if i > 0 {
                        self.promote_ig_cookie(ck).await;
                    }
                    if let Some(u) = private_user {
                        self.ig_access.lock().await.insert(u.to_ascii_lowercase(), ck.clone());
                    }
                    return (Some(ck.clone()), Ok(v));
                }
                Err(e) => {
                    // 429 is per account/IP, not per cookie: the other sessions
                    // would only add requests to the throttle.
                    let throttled = e.to_string().contains("429");
                    last_err = Some(e);
                    if throttled {
                        break;
                    }
                }
            }
        }
        if let Some((ck, v)) = first_ok {
            return (Some(ck), Ok(v));
        }
        (None, Err(last_err.unwrap_or_else(|| anyhow::anyhow!("all Instagram sessions failed"))))
    }

    /// Is `user` known (from an earlier visit / lookup) to be private?
    async fn ig_is_private(&self, user: &str) -> bool {
        self.ig_library
            .snapshot()
            .await
            .accounts
            .get(&user.to_ascii_lowercase())
            .and_then(|a| a.is_private)
            .unwrap_or(false)
    }
}

/// Classify a canonical Instagram page URL into `(account_from_url, IgCaught)`.
/// `account` is `None` for `/p/…` and `/stories/highlights/…` (no username in
/// the path) — those get a background owner resolve.
fn ig_caught_of(url: &str) -> Option<(Option<String>, IgCaught)> {
    let rest = url.split("instagram.com/").nth(1)?;
    let segs: Vec<&str> = rest.split(['/', '?', '#']).filter(|s| !s.is_empty()).collect();
    let mk = |account: Option<String>, kind: &str, key: String| {
        Some((account, IgCaught { kind: kind.to_string(), key, url: url.to_string(), seen: unix_now() }))
    };
    // A post/reel/igtv shortcode: 5-30 of [A-Za-z0-9_-], and not one of IG's
    // own path words (`/reels/audio/<id>` is a music page, not a reel).
    fn is_shortcode(s: &str) -> bool {
        (5..=30).contains(&s.len())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            && !matches!(s, "audio" | "tags" | "locations" | "explore" | "saved" | "liked" | "audio_page")
    }
    // Route words that are never a username.
    const NOT_A_USER: &[&str] = &[
        "p", "reel", "reels", "tv", "stories", "explore", "directory", "accounts",
        "about", "developer", "legal", "privacy", "terms", "web", "api", "graphql",
        "challenge", "session", "emails", "push", "ajax", "oauth",
    ];
    match segs.as_slice() {
        ["p", code, ..] if is_shortcode(code) => mk(None, "post", code.to_string()),
        ["reel" | "reels", code, ..] if is_shortcode(code) => mk(None, "reel", code.to_string()),
        ["tv", code, ..] if is_shortcode(code) => mk(None, "igtv", code.to_string()),
        ["stories", "highlights", id, ..] if is_shortcode(id) => mk(None, "highlight", id.to_string()),
        ["stories", user, ..] if !NOT_A_USER.contains(user) => {
            mk(Some(user.to_string()), "story", String::new())
        }
        [user] if !NOT_A_USER.contains(user) => mk(Some(user.to_string()), "profile", String::new()),
        _ => None,
    }
}

/// Record a page-URL detection into `state.detected` (deduped) so it shows in
/// the detection panel. Mirrors the inner block of `page()`. Returns the new
/// `VideoListItem` when one was actually added.
async fn ensure_page_detection(
    state: &Arc<AppState>,
    url: &str,
    title: Option<String>,
    cookie: Option<String>,
) -> Option<VideoListItem> {
    let cfg = state.config.settings.get().await.backends;
    let provider = luedd_core::backend::provider_label(state.registry.quick_id(url, &cfg)).to_string();
    let mut detected = state.detected.lock().await;
    if let Some(existing) = detected.iter_mut().find(|m| m.url == url) {
        // Same page already offered — but a SPA (YouTube, Instagram) posts the
        // stale/generic title first and re-posts the settled one a beat later.
        // An explicit non-empty title that differs always wins.
        let update = title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty() && Some(*t) != existing.page_title.as_deref());
        if let Some(t) = update {
            existing.page_title = Some(t.to_string());
            let refreshed = to_video_list_item(
                &existing.id, url, Some(url), Some(t), Some(url), false, true, &provider, None,
            );
            if let Some(tx) = &state.config.on_new_detection {
                let _ = tx.send(refreshed.clone());
            }
            return Some(refreshed);
        }
        return None;
    }
    let id = format!("v{}", state.next_id.fetch_add(1, Ordering::Relaxed));
    let item =
        to_video_list_item(&id, url, Some(url), title.as_deref(), Some(url), false, true, &provider, None);
    if let Some(tx) = &state.config.on_new_detection {
        let _ = tx.send(item.clone());
    }
    detected.push(DetectedMedia {
        id,
        url: url.to_string(),
        tab_url: Some(url.to_string()),
        page_title: title,
        page_url: Some(url.to_string()),
        request_headers: HashMap::new(),
        cookie,
        user_agent: None,
        is_image: false,
        is_page: true,
        kind_hint: None,
        provider,
    });
    Some(item)
}

/// Record an Instagram detection into the persistent library + remember its
/// cookie; kick off a background owner resolve for account-less URLs.
async fn record_ig_catch(state: &Arc<AppState>, url: &str, cookie: Option<&str>) {
    if let Some(c) = cookie {
        state.remember_ig_cookie(c).await;
    }
    let Some((account, caught)) = ig_caught_of(url) else { return };
    let _ = state.ig_library.record(account.as_deref(), caught).await;
    if account.is_none() {
        let st = state.clone();
        let u = url.to_string();
        tokio::spawn(async move {
            let cfg = st.config.settings.get().await.backends;
            let cookie = st.ig_cookie(None).await;
            if let Some(owner) = st.instagram.resolve_account(&u, cookie.as_deref(), &cfg.instagram).await {
                let owner = owner.trim_start_matches('@').to_string();
                let _ = st.ig_library.set_account(&u, &owner).await;
                // the viewer polls /ig/profiles, so it picks the move up on its own
            }
        });
    }
}

// ------------------------------------------------------------------------
// yt-dlp viewer — caught channels, mirrors the /ig/* block above
// ------------------------------------------------------------------------

/// `(site, YtCaught)` for a yt-dlp *watchable* page URL. Returns `None` for
/// feed / home / search / bare-profile pages that aren't a single video, so
/// they never enter the library. The `-J` resolver fills in the channel later.
fn yt_caught_of(url: &str, title: Option<String>) -> Option<(String, YtCaught)> {
    let after = url.split("://").nth(1)?;
    let host = after.split(['/', '?', '#']).next()?;
    let site = host.strip_prefix("www.").unwrap_or(host).to_ascii_lowercase();
    let path = after.split_once('/').map(|(_, p)| p).unwrap_or("");
    let segs: Vec<&str> = path.split(['/', '?', '#']).filter(|s| !s.is_empty()).collect();

    // A watchable URL yields a video id; anything else is not a catch.
    let (id, thumbnail): (String, Option<String>) = match site.as_str() {
        "youtu.be" => {
            let v = segs.first().filter(|s| s.len() >= 6)?;
            ((*v).to_string(), Some(format!("https://i.ytimg.com/vi/{v}/hqdefault.jpg")))
        }
        "youtube.com" => {
            let v = if url.contains("watch?") || url.contains("&v=") || url.contains("?v=") {
                url.split("v=").nth(1).map(|s| s.split('&').next().unwrap_or(s))
            } else {
                ["shorts", "live", "embed", "clip"]
                    .iter()
                    .find_map(|p| (segs.first() == Some(p)).then(|| segs.get(1).copied()).flatten())
            };
            let v = v.filter(|s| s.len() >= 6)?;
            (v.to_string(), Some(format!("https://i.ytimg.com/vi/{v}/hqdefault.jpg")))
        }
        "twitch.tv" => match segs.as_slice() {
            ["videos", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => (format!("v{id}"), None),
            [_ch, "clip", slug, ..] => ((*slug).to_string(), None),
            _ => return None,
        },
        "twitter.com" | "x.com" => match segs.as_slice() {
            [_user, "status", id, ..] if id.chars().all(|c| c.is_ascii_digit()) => {
                ((*id).to_string(), None)
            }
            _ => return None,
        },
        "vimeo.com" => {
            let id = segs.first().filter(|s| s.chars().all(|c| c.is_ascii_digit()))?;
            ((*id).to_string(), None)
        }
        "tiktok.com" => match segs.as_slice() {
            [_user, "video", id, ..] => ((*id).to_string(), None),
            _ => return None,
        },
        "reddit.com" => match segs.as_slice() {
            ["r", _sub, "comments", id, ..] => ((*id).to_string(), None),
            _ => return None,
        },
        // dailymotion / bilibili / soundcloud / facebook: accept a 2+-segment
        // path (a real permalink), reject the bare host / a 1-segment profile.
        _ if segs.len() >= 2 => (slug(url), None),
        _ => return None,
    };

    // Canonical URL, so the same video caught via different query params
    // (`&list=…&index=2` vs `&index=3`, `?si=…`, tracking) is one entry and
    // re-downloads don't drag in a whole autoplay playlist.
    let canon = match site.as_str() {
        "youtube.com" | "youtu.be" => match segs.first().copied() {
            Some(k @ ("shorts" | "live" | "embed" | "clip")) => {
                format!("https://www.youtube.com/{k}/{id}")
            }
            _ => format!("https://www.youtube.com/watch?v={id}"),
        },
        _ => {
            let b = url.split(['?', '#']).next().unwrap_or(url);
            b.strip_suffix('/').unwrap_or(b).to_string()
        }
    };

    Some((
        site,
        YtCaught {
            id,
            url: canon,
            title: title.unwrap_or_default(),
            thumbnail,
            duration: None,
            uploader: None,
            upload_date: None,
            view_count: None,
            resolved: false,
            seen: unix_now(),
        },
    ))
}

fn slug(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).take(24).collect()
}

/// Record a caught yt-dlp video (channel unknown → the UNRESOLVED bucket).
/// Does NOT fork `yt-dlp -J` — resolution is lazy, kicked by `/yt/channels`.
async fn record_yt_catch(state: &Arc<AppState>, url: &str, title: Option<String>) {
    let Some((site, caught)) = yt_caught_of(url, title) else { return };
    let _ = state.yt_library.record(luedd_core::yt_library::UNRESOLVED, &site, caught).await;
}

/// Walk the UNRESOLVED bucket, one `yt-dlp -J` at a time with a gap, moving each
/// caught video under its real channel. Idempotent — guarded by `yt_resolving`.
fn spawn_yt_resolver(state: Arc<AppState>) {
    if state.yt_resolving.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        loop {
            let next = {
                let lib = state.yt_library.snapshot().await;
                lib.channels
                    .get(luedd_core::yt_library::UNRESOLVED)
                    .and_then(|c| c.caught.first().map(|x| x.url.clone()))
            };
            let Some(url) = next else { break };
            let cfg = state.config.settings.get().await.backends;
            match state.ytdlp.probe_meta(&url, &cfg, None).await {
                Ok(m) => {
                    let key = m
                        .channel_id
                        .clone()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| slug(m.channel_url.as_deref().unwrap_or(&url)));
                    let r = YtResolve {
                        channel_key: key,
                        channel_name: m.channel.clone().unwrap_or_default(),
                        channel_url: m.channel_url.clone(),
                        avatar_url: None,
                        video_id: m.id.clone(),
                        title: m.title.clone(),
                        thumbnail: m.thumbnail.clone(),
                        duration: m.duration,
                        uploader: m.uploader.clone(),
                        upload_date: m.upload_date.clone(),
                        view_count: m.view_count,
                    };
                    let _ = state.yt_library.resolve(&url, &r).await;

                    // Fetch the channel avatar once, if this channel still lacks one.
                    if let Some(chan_url) = m.channel_url.clone().filter(|s| !s.is_empty()) {
                        let key = m
                            .channel_id
                            .clone()
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| slug(&chan_url));
                        let need_avatar = state
                            .yt_library
                            .snapshot()
                            .await
                            .channels
                            .get(&key)
                            .is_some_and(|c| c.avatar_url.is_none());
                        if need_avatar {
                            if let Some(av) = state.ytdlp.channel_avatar(&chan_url, &cfg).await {
                                let _ = state.yt_library.set_channel_avatar(&key, &av).await;
                            }
                        }
                    }
                }
                Err(e) => {
                    // Not a real video page (private / deleted / a feed or profile
                    // page). Drop it so the loop doesn't spin forever.
                    tracing::warn!(%url, error = %e, "yt-dlp -J resolve failed; forgetting");
                    let _ = state.yt_library.forget(&url).await;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        }
        state.yt_resolving.store(false, Ordering::SeqCst);
    });
}

#[derive(Debug, Deserialize)]
struct YtKeyReq {
    key: String,
}

#[derive(Debug, Deserialize)]
struct YtUrlReq {
    url: String,
}

#[derive(Debug, Deserialize)]
struct YtQueueReq {
    url: String,
    #[serde(default)]
    quality: Option<String>,
    #[serde(default)]
    subs: Option<String>,
    #[serde(default)]
    thumbnail: bool,
    #[serde(default)]
    chapters: bool,
}

/// Caught-channels list for the yt-dlp viewer home. Also kicks the lazy resolver.
async fn yt_channels(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let lib = state.yt_library.snapshot().await;
    let mut channels = Vec::new();
    let mut unresolved = 0usize;
    for (key, ch) in &lib.channels {
        if key == luedd_core::yt_library::UNRESOLVED {
            unresolved = ch.caught.len();
            continue;
        }
        channels.push(serde_json::json!({
            "key": ch.key,
            "name": if ch.name.is_empty() { ch.key.clone() } else { ch.name.clone() },
            "site": ch.site,
            "avatar": ch.avatar_url,
            "channel_url": ch.channel_url,
            "caught_count": ch.caught.len(),
            "last_seen": ch.last_seen,
        }));
    }
    channels.sort_by(|a, b| b["last_seen"].as_i64().unwrap_or(0).cmp(&a["last_seen"].as_i64().unwrap_or(0)));
    if unresolved > 0 {
        spawn_yt_resolver(state.clone());
    }
    Json(serde_json::json!({ "channels": channels, "unresolved": unresolved }))
}

/// One channel's caught videos, from the library (no network).
async fn yt_channel(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<YtKeyReq>(&body) else {
        return Json(serde_json::json!({ "error": "bad request" }));
    };
    let lib = state.yt_library.snapshot().await;
    let Some(ch) = lib.channels.get(&req.key) else {
        return Json(serde_json::json!({ "error": "unknown channel" }));
    };
    let mut videos: Vec<_> = ch
        .caught
        .iter()
        .map(|c| {
            serde_json::json!({
                "id": c.id, "url": c.url, "title": c.title, "thumbnail": c.thumbnail,
                "duration": c.duration, "upload_date": c.upload_date, "view_count": c.view_count,
                "uploader": c.uploader, "resolved": c.resolved,
            })
        })
        .collect();
    videos.reverse(); // newest catch first
    Json(serde_json::json!({
        "channel": {
            "key": ch.key, "name": if ch.name.is_empty() { ch.key.clone() } else { ch.name.clone() },
            "site": ch.site, "avatar": ch.avatar_url, "channel_url": ch.channel_url,
        },
        "videos": videos,
    }))
}

/// Full metadata + format list for one video — forks `yt-dlp -J` on demand.
async fn yt_video(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<YtUrlReq>(&body) else {
        return Json(serde_json::json!({ "error": "bad request" }));
    };
    let cfg = state.config.settings.get().await.backends;
    let meta = match state.ytdlp.probe_meta(&req.url, &cfg, None).await {
        Ok(m) => m,
        Err(e) => return Json(serde_json::json!({ "error": e.to_string() })),
    };
    let ctx = RequestContext::default();
    let formats = state
        .ytdlp
        .probe_qualities(&probe_req(req.url.clone(), ctx, cfg))
        .await
        .unwrap_or_default();
    Json(serde_json::json!({ "meta": meta, "formats": formats }))
}

/// Queue a yt-dlp download with the chosen quality + extras.
async fn yt_queue(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<YtQueueReq>(&body) else {
        return Json(serde_json::json!({ "queued": false }));
    };
    let mut extras: std::collections::BTreeMap<String, String> = Default::default();
    if let Some(s) = req.subs.filter(|s| !s.trim().is_empty()) {
        extras.insert("subs".into(), s);
    }
    if req.thumbnail {
        extras.insert("thumbnail".into(), "1".into());
    }
    if req.chapters {
        extras.insert("chapters".into(), "1".into());
    }
    {
        let st = state.clone();
        let u = req.url.clone();
        tokio::spawn(async move { record_yt_catch(&st, &u, None).await });
    }
    let id =
        queue_url(&state, req.url, None, None, HashMap::new(), None, req.quality, extras, None, None, None, false).await;
    Json(serde_json::json!({ "queued": id.is_some() }))
}

/// Caught-library sizes for the main window's header badges.
async fn library_counts(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let ig = state
        .ig_library
        .snapshot()
        .await
        .accounts
        .keys()
        .filter(|k| *k != UNRESOLVED)
        .count();
    let yt = state
        .yt_library
        .snapshot()
        .await
        .channels
        .keys()
        .filter(|k| *k != luedd_core::yt_library::UNRESOLVED)
        .count();
    let json = state.json_library.len().await;
    Json(serde_json::json!({ "instagram": ig, "ytdlp": yt, "json": json }))
}

#[derive(Debug, Deserialize)]
struct IgUserReq {
    username: String,
}

#[derive(Debug, Deserialize)]
struct IgPostsReq {
    username: String,
    after: Option<String>,
}

#[derive(Debug, Deserialize)]
struct IgIdReq {
    id: String,
}

#[derive(Debug, Deserialize)]
struct IgQueueReq {
    url: String,
    /// Shortcode of the post this file belongs to (a single carousel slide):
    /// its owner names the destination folder.
    #[serde(default)]
    post: Option<String>,
    /// Account this file is the avatar of: names the destination folder, and
    /// the URL is remembered as that account's avatar.
    #[serde(default)]
    user: Option<String>,
}

/// The caught-accounts list for the profile viewer's home screen.
async fn ig_profiles(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    // Clear out junk that can never resolve (mis-parsed music / explore pages),
    // so the viewer stops showing a stuck "resolving N…".
    let _ = state
        .ig_library
        .prune_unresolved(|c| ig_caught_of(&c.url).map(|(a, _)| a.is_none()).unwrap_or(false))
        .await;
    let lib = state.ig_library.snapshot().await;
    let mut accounts = Vec::new();
    let mut unresolved = 0usize;
    for (key, acct) in &lib.accounts {
        if key == UNRESOLVED {
            unresolved = acct.caught.len();
            continue;
        }
        let mut kinds: Vec<String> = acct.caught.iter().map(|c| c.kind.clone()).collect();
        kinds.sort();
        kinds.dedup();
        // "caught" = actual content (posts / reels / highlights / a live story),
        // not a bare profile visit — that only put the account in this list.
        let caught_count = acct.caught.iter().filter(|c| c.kind != "profile").count();
        accounts.push(serde_json::json!({
            "username": acct.username,
            "caught_count": caught_count,
            "kinds": kinds,
            "last_seen": acct.last_seen,
            "avatar": acct.avatar_url,
            "is_private": acct.is_private,
        }));
    }
    accounts.sort_by(|a, b| b["last_seen"].as_i64().unwrap_or(0).cmp(&a["last_seen"].as_i64().unwrap_or(0)));
    Json(serde_json::json!({ "accounts": accounts, "unresolved": unresolved }))
}

async fn ig_profile(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgUserReq>(&body) else {
        return Json(serde_json::json!({ "error": "bad request" }));
    };
    let cfg = state.config.settings.get().await.backends;
    // not captured yet: have the browser open the profile page (background tab)
    luedd_core::backend::instagram::ensure_profile_meta(&req.username).await;
    let resolved;
    let header = {
        let inst = state.instagram.clone();
        let igc = cfg.instagram.clone();
        let user = req.username.clone();
        let (_ck, res) = state
            .ig_try(None, move |ck| {
                let (inst, igc, user) = (inst.clone(), igc.clone(), user.clone());
                async move {
                    let h = inst.profile_header(&user, ck.as_deref(), &igc).await;
                    if h.complete || !h.profile_pic_url.is_empty() {
                        Ok(h)
                    } else {
                        anyhow::bail!("web_profile_info blocked for this session")
                    }
                }
            })
            .await;
        resolved = res.is_ok();
        match res {
            Ok(h) => h,
            // Every session was blocked (IG throttling). Don't burn another
            // request — hand back a username-only header; the viewer shows its
            // "rate limited" note.
            Err(_) => ProfileHeader {
                username: req.username.clone(),
                full_name: String::new(),
                biography: String::new(),
                profile_pic_url: String::new(),
                // privacy learned earlier (browser / past lookup) beats a blank guess
                is_private: state.ig_library.snapshot().await.accounts
                    .get(&req.username.to_ascii_lowercase()).and_then(|a| a.is_private).unwrap_or(false),
                is_verified: false,
                external_url: None,
                post_count: 0,
                follower_count: 0,
                following_count: 0,
                complete: false,
            },
        }
    };
    if resolved {
        // The viewer's own lookup just confirmed this account exists on
        // Instagram — count that the same as a browser visit so it shows up
        // in the accounts grid without needing the extension to catch it.
        let url = format!("https://www.instagram.com/{}/", req.username);
        record_ig_catch(&state, &url, None).await;
    }
    if !header.profile_pic_url.is_empty() {
        let (st, user, pic) = (state.clone(), req.username.clone(), header.profile_pic_url.clone());
        tokio::spawn(async move { st.ig_library.set_avatar(&user, &pic).await.ok(); });
    }
    // Only a full header knows privacy; the fallback ones hardcode `false`.
    if header.complete {
        let (st, user, private) = (state.clone(), req.username.clone(), header.is_private);
        tokio::spawn(async move { st.ig_library.set_private(&user, private).await.ok(); });
    }
    // `story_items` is a second IG round-trip — keep it off the critical path.
    // The viewer always fetches `/ig/story` separately and hides the row if empty.
    let has_story = true;
    let caught = state
        .ig_library
        .snapshot()
        .await
        .accounts
        .get(&req.username.to_ascii_lowercase())
        .map(|a| a.caught.clone())
        .unwrap_or_default();
    // Whether we HAVE a session at all — not whether this fetch happened to
    // succeed. A blocked/throttled request must not read as "you're logged out".
    let has_cookie = state.ig_candidates(None).await.iter().any(|c| c.contains("sessionid="));
    Json(serde_json::json!({ "header": header, "has_story": has_story, "caught": caught, "cookie": has_cookie }))
}

/// The extension pushes the current instagram.com cookie here (on connect and
/// periodically), so `/ig/*` calls have a session even before any IG page
/// detection this run. Kept in memory and mirrored to an on-disk cache so it
/// also survives a restart.
async fn ig_cookie(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    #[derive(serde::Deserialize)]
    struct Req {
        cookie: Option<String>,
        #[serde(default)]
        ua: Option<String>,
    }
    let req = serde_json::from_slice::<Req>(&body).ok();
    if let Some(ua) = req.as_ref().and_then(|r| r.ua.as_deref()) {
        luedd_core::backend::instagram::set_user_agent(ua);
    }
    let ok = match req.and_then(|r| r.cookie) {
        Some(c) if c.contains("sessionid=") => {
            state.remember_ig_cookie(&c).await;
            true
        }
        _ => false,
    };
    Json(serde_json::json!({ "ok": ok }))
}

async fn ig_posts(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgPostsReq>(&body) else {
        return Json(serde_json::json!({ "error": "bad request" }));
    };
    let cfg = state.config.settings.get().await.backends;
    let inst = state.instagram.clone();
    let igc = cfg.instagram.clone();
    let (user, after) = (req.username.clone(), req.after.clone());
    // A private account's empty first page means "this session can't see it":
    // only then is it worth trying the other sessions.
    let private = state.ig_is_private(&user).await;
    let first_page = after.is_none();
    let (_ck, res) = state
        .ig_try_with(None, private.then_some(req.username.as_str()), |r: &(Vec<_>, Option<String>)| !(private && first_page && r.0.is_empty()), move |ck| {
            let (inst, igc, user, after) = (inst.clone(), igc.clone(), user.clone(), after.clone());
            async move { inst.profile_posts(&user, ck.as_deref(), &igc, after.as_deref()).await }
        })
        .await;
    match res {
        Ok((posts, next)) => Json(serde_json::json!({ "posts": posts, "next": next })),
        Err(e) => Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn ig_highlights(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgUserReq>(&body) else {
        return Json(serde_json::json!({ "highlights": [] }));
    };
    let cfg = state.config.settings.get().await.backends;
    let cookie = state.ig_cookie(None).await;
    let hl = state.instagram.highlights_tray(&req.username, cookie.as_deref(), &cfg.instagram).await;
    Json(serde_json::json!({ "highlights": hl }))
}

async fn ig_story(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgUserReq>(&body) else {
        return Json(serde_json::json!({ "error": "bad request" }));
    };
    let cfg = state.config.settings.get().await.backends;
    let inst = state.instagram.clone();
    let igc = cfg.instagram.clone();
    let user = req.username.clone();
    let private = state.ig_is_private(&user).await;
    let (_ck, res) = state
        .ig_try_with(None, private.then_some(req.username.as_str()), |r: &Vec<_>| !(private && r.is_empty()), move |ck| {
            let (inst, igc, user) = (inst.clone(), igc.clone(), user.clone());
            async move { inst.story_items(&user, ck.as_deref(), &igc).await }
        })
        .await;
    match res {
        Ok(items) => Json(serde_json::json!({ "items": items })),
        Err(e) => Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn ig_highlight(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgIdReq>(&body) else {
        return Json(serde_json::json!({ "error": "bad request" }));
    };
    let cfg = state.config.settings.get().await.backends;
    let inst = state.instagram.clone();
    let igc = cfg.instagram.clone();
    let id = req.id.clone();
    let (_ck, res) = state
        .ig_try(None, move |ck| {
            let (inst, igc, id) = (inst.clone(), igc.clone(), id.clone());
            async move { inst.highlight_items(&id, ck.as_deref(), &igc).await }
        })
        .await;
    match res {
        Ok(items) => Json(serde_json::json!({ "items": items })),
        Err(e) => Json(serde_json::json!({ "error": e.to_string() })),
    }
}

async fn ig_post(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgIdReq>(&body) else {
        return Json(serde_json::json!({ "error": "bad request" }));
    };
    let cfg = state.config.settings.get().await.backends;
    let inst = state.instagram.clone();
    let igc = cfg.instagram.clone();
    let id = req.id.clone();
    let (cookie, res) = state
        .ig_try(None, move |ck| {
            let (inst, igc, id) = (inst.clone(), igc.clone(), id.clone());
            async move { inst.post_media(&id, ck.as_deref(), &igc).await }
        })
        .await;
    match res {
        Ok((items, caption)) => {
            // a post pulled up in the viewer is also a catch: record it in the
            // background so the response isn't held up by the library write / detection
            let st = state.clone();
            let id = req.id.clone();
            tokio::spawn(async move {
                let url = format!("https://www.instagram.com/p/{id}");
                record_ig_catch(&st, &url, cookie.as_deref()).await;
                ensure_page_detection(&st, &url, None, cookie).await;
            });
            Json(serde_json::json!({ "items": items, "caption": caption }))
        }
        Err(e) => Json(serde_json::json!({ "error": e.to_string() })),
    }
}

#[derive(serde::Deserialize)]
struct IgCaptureReq {
    /// The post / reel page the extension loaded.
    url: String,
    /// The media object (`code`, `image_versions2`, `video_versions`, ...) found
    /// in that page by the extension, running in the user's own browser.
    media: serde_json::Value,
}

/// The extension hands over a post's media JSON taken from the page it loaded in
/// the user's logged-in browser, so the app never has to call Instagram's API.
async fn ig_capture(body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgCaptureReq>(&body) else {
        return Json(serde_json::json!({ "ok": false }));
    };
    let Some(code) = luedd_core::backend::instagram::shortcode_of(&req.url) else {
        return Json(serde_json::json!({ "ok": false }));
    };
    // must really be this post's media, not some other object from the page
    let same = req.media.get("code").and_then(|c| c.as_str()) == Some(code.as_str());
    if !same || req.media.get("image_versions2").is_none() && req.media.get("carousel_media").is_none() {
        return Json(serde_json::json!({ "ok": false }));
    }
    luedd_core::backend::instagram::store_capture(&code, req.media);
    tracing::info!(%code, "instagram post captured from the browser");
    Json(serde_json::json!({ "ok": true }))
}

#[derive(serde::Deserialize)]
struct IgProfileMetaReq {
    username: String,
    #[serde(default)]
    full_name: String,
    #[serde(default)]
    biography: String,
    #[serde(default)]
    profile_pic_url: String,
    #[serde(default)]
    is_private: bool,
    #[serde(default)]
    is_verified: bool,
    #[serde(default)]
    external_url: Option<String>,
    #[serde(default)]
    post_count: u64,
    #[serde(default)]
    follower_count: u64,
    #[serde(default)]
    following_count: u64,
    #[serde(default)]
    highlights: Vec<IgHighlightTile>,
}

#[derive(serde::Deserialize)]
struct IgHighlightTile {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    cover_url: Option<String>,
}

/// The extension reads the profile page's header (name, counts, avatar) and
/// highlight tiles from the page itself, for the profile viewer.
async fn ig_profile_meta(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    use luedd_core::backend::instagram::{store_profile_meta, HighlightMeta, ProfileHeader};
    let Ok(r) = serde_json::from_slice::<IgProfileMetaReq>(&body) else {
        return Json(serde_json::json!({ "ok": false }));
    };
    let username = r.username.trim_start_matches('@').to_string();
    // a header without a name, counts or picture is a half-loaded page: ignore it
    if r.full_name.is_empty() && r.profile_pic_url.is_empty() && r.follower_count == 0 && r.post_count == 0 {
        tracing::info!(user = %username, "profile header ignored: the page gave no name, picture or counts");
        return Json(serde_json::json!({ "ok": false }));
    }
    if username.is_empty() || username.len() > 64 {
        return Json(serde_json::json!({ "ok": false }));
    }
    if !r.profile_pic_url.is_empty() {
        let (st, u, pic) = (state.clone(), username.clone(), r.profile_pic_url.clone());
        tokio::spawn(async move { st.ig_library.set_avatar(&u, &pic).await.ok(); });
    }
    tracing::info!(user = %username, name = !r.full_name.is_empty(), pic = !r.profile_pic_url.is_empty(), followers = r.follower_count, "profile header captured from the browser");
    let hdr = ProfileHeader {
        username,
        full_name: r.full_name,
        biography: r.biography,
        profile_pic_url: r.profile_pic_url,
        is_private: r.is_private,
        is_verified: r.is_verified,
        external_url: r.external_url.filter(|s| !s.is_empty()),
        post_count: r.post_count,
        follower_count: r.follower_count,
        following_count: r.following_count,
        complete: true,
    };
    let tray = r
        .highlights
        .into_iter()
        .map(|h| HighlightMeta { id: h.id, title: h.title, cover_url: h.cover_url })
        .collect();
    store_profile_meta(hdr, tray);
    Json(serde_json::json!({ "ok": true }))
}

#[derive(serde::Deserialize)]
struct IgJsonReq {
    /// The Instagram API / GraphQL response body the page itself received.
    json: serde_json::Value,
}

/// The extension copies the JSON the Instagram page already fetched (story
/// reels, profile grid pages, feed) so stories, highlights and profile posts
/// can be previewed and downloaded without the app calling Instagram.
async fn ig_json(body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgJsonReq>(&body) else {
        return Json(serde_json::json!({ "ok": false }));
    };
    let (posts, reels) = luedd_core::backend::instagram::ingest(&req.json);
    if posts + reels > 0 {
        tracing::info!(posts, reels, "instagram data captured from the browser");
    }
    Json(serde_json::json!({ "ok": true, "posts": posts, "reels": reels }))
}

#[derive(serde::Deserialize)]
struct IgPageThumbReq {
    /// The instagram.com page the extension is showing.
    url: String,
    /// A ready-made frame (data URL) grabbed from the page's video...
    #[serde(default)]
    data: Option<String>,
    /// ...or the URL of the image the page already displays.
    #[serde(default)]
    thumb_url: Option<String>,
    #[serde(default)]
    square: bool,
    /// The profile page says the account is private.
    #[serde(default)]
    private: bool,
    /// A second page URL the same image stands for (`/stories/<user>` while the
    /// page shows `/stories/<user>/<id>`).
    #[serde(default)]
    alias: Option<String>,
}

/// The extension hands over the story frame / avatar its page is showing, so
/// the detected-downloads tile has a preview even when IG's APIs are throttled.
async fn ig_page_thumb(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgPageThumbReq>(&body) else {
        return Json(serde_json::json!({ "ok": false }));
    };
    if req.private {
        if let Some((Some(account), _)) = ig_caught_of(&req.url) {
            let st = state.clone();
            tokio::spawn(async move { st.ig_library.set_private(&account, true).await.ok(); });
        }
    }
    let kind = if req.square { "square" } else { "image" };
    let preview: Option<Preview> = match (&req.data, &req.thumb_url) {
        (Some(d), _) if d.starts_with("data:image/") && d.len() < 600_000 => Some((d.clone(), kind)),
        (_, Some(u)) if u.starts_with("http") => {
            let client = state.manager.http_client();
            fetch_image_data_url(&client, u).await.map(|(url, _)| (url, kind))
        }
        _ => None,
    };
    let ok = preview.is_some();
    tracing::info!(url = %req.url, alias = ?req.alias, ok, from_data = req.data.is_some(), thumb_url = ?req.thumb_url.as_deref().map(|u| &u[..u.len().min(80)]), "page thumbnail from extension");
    if let Some(p) = preview {
        let mut thumbs = state.page_thumbs.lock().await;
        // the tray-level URL keeps the first story seen, not the latest
        if let Some(alias) = &req.alias {
            thumbs.entry(canonical_page_url(alias)).or_insert_with(|| p.clone());
        }
        thumbs.insert(canonical_page_url(&req.url), p);
    }
    Json(serde_json::json!({ "ok": ok }))
}

async fn ig_queue(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<IgQueueReq>(&body) else {
        return Json(serde_json::json!({ "queued": false }));
    };
    let cookie = state.ig_cookie(None).await;
    // an instagram.com page URL queued from the viewer is also a catch — record
    // it in the background so the queue call returns as soon as the entry is added
    if req.url.contains("instagram.com/") && !req.url.contains("cdninstagram.com") {
        let st = state.clone();
        let canon = canonical_page_url(&req.url);
        let ck = cookie.clone();
        tokio::spawn(async move {
            record_ig_catch(&st, &canon, ck.as_deref()).await;
            ensure_page_detection(&st, &canon, None, ck).await;
        });
    }
    let (author_hint, dir_hint) = match req.post.as_deref().filter(|c| !c.is_empty()) {
        Some(code) => {
            let cfg = state.config.settings.get().await.backends;
            let post_url = format!("https://www.instagram.com/p/{code}/");
            match state.instagram.resolve_account(&post_url, cookie.as_deref(), &cfg.instagram).await {
                Some(owner) => {
                    let owner = owner.trim_start_matches('@').to_string();
                    (Some(format!("@{owner}")), Some(owner))
                }
                None => (None, None),
            }
        }
        None => (None, None),
    };
    let (author_hint, dir_hint) = match req.user.as_deref().map(|u| u.trim_start_matches('@')).filter(|u| !u.is_empty()) {
        Some(user) => {
            let (st, u, pic) = (state.clone(), user.to_string(), req.url.clone());
            tokio::spawn(async move { st.ig_library.set_avatar(&u, &pic).await.ok(); });
            (Some(format!("@{user}")), Some(user.to_string()))
        }
        None => (author_hint, dir_hint),
    };
    let id = queue_url(&state, req.url, None, None, HashMap::new(), cookie, None, Default::default(), None, author_hint, dir_hint, false).await;
    Json(serde_json::json!({ "queued": id.is_some() }))
}

// ------------------------------------------------------------------------
// Profile archive — download a whole account page-by-page, resumably
// ------------------------------------------------------------------------

/// The shortcode in an `instagram.com/p/<code>/` or `/reel/<code>/` URL.
fn ig_shortcode_of(url: &str) -> Option<&str> {
    let rest = url.split("instagram.com/").nth(1)?;
    let mut segs = rest.split(['/', '?', '#']).filter(|s| !s.is_empty());
    match segs.next()? {
        "p" | "reel" | "reels" | "tv" => segs.next().filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// Does this download entry belong to `user_lc` (already lowercased, no `@`)?
/// Matches the archive-tagged author, or — for posts grabbed one-by-one before
/// the archive feature, or with a drifted author — a `<user>` path segment in
/// the output, or `/<user>/` in the source URL.
fn ig_entry_belongs_to(e: &DownloadEntry, user_lc: &str) -> bool {
    if e.author.as_deref().map(|a| a.trim_start_matches('@').eq_ignore_ascii_case(user_lc)) == Some(true) {
        return true;
    }
    let seg_hit = |p: &std::path::Path| {
        p.components()
            .any(|c| c.as_os_str().to_str().map(|s| s.eq_ignore_ascii_case(user_lc)) == Some(true))
    };
    if seg_hit(&e.dest)
        || e.extra_files.iter().any(|p| seg_hit(p))
        || e.out_dir.as_deref().map(seg_hit) == Some(true)
    {
        return true;
    }
    ig_shortcode_of(&e.url).is_some() && e.url.to_ascii_lowercase().contains(&format!("/{user_lc}/"))
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum OnDisk {
    /// Every file the run produced is present.
    Full,
    /// Some files present, some missing (a carousel item failed, or was deleted).
    Partial,
    /// Nothing on disk.
    None,
}

/// How much of a finished entry's output survives on disk.
fn entry_on_disk(e: &DownloadEntry) -> OnDisk {
    // Count named files first.
    let named_present = std::iter::once(&e.dest)
        .chain(&e.extra_files)
        .filter(|p| p.is_file())
        .count();
    let named_total = 1 + e.extra_files.len();

    // A dedicated folder (legacy per-post layout): fall back to "anything here".
    let dir_has_files = e
        .out_dir
        .as_ref()
        .map(|d| std::fs::read_dir(d).map(|mut r| r.any(|x| x.is_ok())).unwrap_or(false))
        .unwrap_or(false);

    let present = named_present + usize::from(dir_has_files && named_present == 0);
    if present == 0 {
        return OnDisk::None;
    }
    // Expected count: the recorded item count, else infer from what was stored.
    let want = e.expected_files.map(|n| n as usize).unwrap_or(named_total).max(1);
    if named_present >= want || (dir_has_files && e.expected_files.is_none()) {
        OnDisk::Full
    } else {
        OnDisk::Partial
    }
}


/// Where a post's download sits: `done` (fully on disk) / `partial` (some media
/// missing or deleted) / `active` / `paused` / `failed`. A `Finished` entry with
/// nothing left on disk falls through to `None` so the viewer stops calling it
/// done and the walker re-queues it.
fn ig_post_status(entries: &[DownloadEntry], shortcode: &str) -> Option<&'static str> {
    use luedd_core::queue::DownloadStatus as S;
    entries
        .iter()
        .filter(|e| ig_shortcode_of(&e.url) == Some(shortcode))
        .filter_map(|e| match e.status {
            S::Finished => match entry_on_disk(e) {
                OnDisk::Full => Some("done"),
                OnDisk::Partial => Some("partial"),
                OnDisk::None => None,
            },
            S::Failed | S::Cancelled => Some("failed"),
            S::Paused => Some("paused"),
            _ => Some("active"),
        })
        // done > partial > active > paused > failed
        .min_by_key(|s| match *s {
            "done" => 0,
            "partial" => 1,
            "active" => 2,
            "paused" => 3,
            _ => 4,
        })
}

#[derive(Debug, Deserialize)]
struct ArchiveReq {
    username: String,
    /// `all` | `recent` | `resume` | `stop` | `discard` | `post`
    action: String,
    /// For `post`: the shortcode of the single post to grab.
    #[serde(default)]
    shortcode: Option<String>,
}

/// Start / resume / stop a profile archive, or queue a single page of it.
async fn ig_archive(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<ArchiveReq>(&body) else {
        return Json(serde_json::json!({ "error": "bad request" }));
    };
    let user = req.username.trim().trim_start_matches('@').to_string();
    if user.is_empty() {
        return Json(serde_json::json!({ "error": "no username" }));
    }
    let now = unix_now();

    match req.action.as_str() {
        "stop" => {
            // Flip the job (walker bails within a post), then park the queued
            // downloads. Synchronous but cheap: abort ≤2 running + one bulk
            // write. Doing it inline avoids racing a quick resume.
            if let Some(mut job) = state.ig_library.archive_of(&user).await {
                job.state = ArchiveState::Paused;
                job.updated = now;
                let _ = state.ig_library.set_archive(&user, Some(job)).await;
            }
            set_profile_entries_paused(&state, &user, true).await;
            Json(serde_json::json!({ "ok": true }))
        }
        "discard" => {
            // Drop the job and every not-finished post of this profile. Files
            // already on disk stay. Done SYNCHRONOUSLY (it's ~3 writes: abort
            // ≤2 running + one bulk remove) so a "Newest 24" right after starts
            // from a clean slate — no leftover Paused rows to be mistaken for
            // "already downloaded".
            use luedd_core::queue::DownloadStatus as S;
            state.ig_archive_epoch.fetch_add(1, Ordering::Relaxed);
            let _ = state.ig_library.set_archive(&user, None).await;
            let author = format!("@{}", user.to_ascii_lowercase());
            let ours = |e: &DownloadEntry| {
                e.author.as_deref().map(|a| a.eq_ignore_ascii_case(&author)) == Some(true)
                    && !matches!(e.status, S::Finished)
            };
            let running: Vec<String> = state
                .store
                .list_entries()
                .await
                .into_iter()
                .filter(|e| ours(e) && e.status == S::Downloading)
                .map(|e| e.id)
                .collect();
            for id in running {
                let _ = state.manager.pause_entry(&id).await;
            }
            let _ = state.store.remove_where(|e| ours(e)).await;
            Json(serde_json::json!({ "ok": true }))
        }
        "post" => {
            // Grab a single post (hover-tile "download this one").
            let Some(sc) = req.shortcode.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return Json(serde_json::json!({ "error": "no shortcode" }));
            };
            let url = format!("https://www.instagram.com/p/{sc}/");
            let cookie = state.ig_cookie(None).await;
            let id = queue_url(
                &state,
                url,
                None,
                None,
                HashMap::new(),
                cookie,
                None,
                Default::default(),
                None,
                Some(format!("@{user}")),
                Some(user.clone()),
                true,
            )
            .await;
            let mgr = state.manager.clone();
            tokio::spawn(async move { let _ = mgr.run_queued().await; });
            Json(serde_json::json!({ "queued": id.is_some() }))
        }
        "resume" => {
            // Resume only makes sense for a paused job. Un-park its downloads.
            // Keep walking pages only for an "all" scope — a "recent" grab is
            // one page and done, so its saved cursor must NOT be followed.
            let existing = state.ig_library.archive_of(&user).await;
            set_profile_entries_paused(&state, &user, false).await;
            let walk_more = existing.as_ref().map(|j| j.scope == "all").unwrap_or(false)
                && existing.as_ref().and_then(|j| j.cursor.clone()).is_some();
            let epoch = state.ig_archive_epoch.fetch_add(1, Ordering::Relaxed) + 1;
            let job = match existing {
                Some(mut j) => {
                    j.state = if walk_more { ArchiveState::Running } else { ArchiveState::Done };
                    if !walk_more {
                        j.cursor = None;
                    }
                    j.epoch = epoch;
                    j.updated = now;
                    j
                }
                None => return Json(serde_json::json!({ "ok": true })),
            };
            let _ = state.ig_library.set_archive(&user, Some(job)).await;
            if walk_more {
                spawn_ig_archiver(state.clone(), user.clone(), epoch);
            }
            Json(serde_json::json!({ "ok": true }))
        }
        "all" | "recent" => {
            let scope: String = if req.action == "recent" { "recent".into() } else { "all".into() };
            let total = if scope == "recent" { 24 } else { 0 };
            let epoch = state.ig_archive_epoch.fetch_add(1, Ordering::Relaxed) + 1;
            let job = ArchiveJob {
                state: ArchiveState::Running,
                page: 0,
                cursor: None,
                total,
                queued: 0,
                scope: scope.clone(),
                epoch,
                updated: now,
            };
            let _ = state.ig_library.set_archive(&user, Some(job)).await;
            spawn_ig_archiver(state.clone(), user.clone(), epoch);
            // Live story + saved highlights aren't paged posts — grab them once,
            // alongside the post walk, best-effort (need a session cookie).
            {
                let st = state.clone();
                let u = user.clone();
                tokio::spawn(async move { queue_story_and_highlights(&st, &u).await });
            }
            // Fill in the real post count for an "all" walk in the background.
            if scope == "all" {
                let st = state.clone();
                let u = user.clone();
                tokio::spawn(async move {
                    let cfg = st.config.settings.get().await.backends;
                    let ck = st.ig_cookie(None).await;
                    let n = st.instagram.profile_header(&u, ck.as_deref(), &cfg.instagram).await.post_count;
                    if n > 0 {
                        if let Some(mut j) = st.ig_library.archive_of(&u).await {
                            if j.epoch == epoch {
                                j.total = n;
                                let _ = st.ig_library.set_archive(&u, Some(j)).await;
                            }
                        }
                    }
                });
            }
            Json(serde_json::json!({ "ok": true }))
        }
        other => Json(serde_json::json!({ "error": format!("unknown action {other}") })),
    }
}

/// Queue the account's live story (if any) and every saved highlight,
/// best-effort. No-op without a session cookie — stories/highlights need one.
async fn queue_story_and_highlights(state: &Arc<AppState>, user: &str) {
    let Some(cookie) = state.ig_cookie_for(user).await else { return };
    let cfg = state.config.settings.get().await.backends;
    let author = format!("@{user}");
    // Skip the story fetch entirely when there's no active story — otherwise
    // the download stalls waiting on a REST call that returns nothing to save.
    let has_story = state
        .instagram
        .story_items(user, Some(&cookie), &cfg.instagram)
        .await
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    if has_story {
        let story_url = format!("https://www.instagram.com/stories/{user}/");
        queue_url(
            state,
            story_url,
            None,
            None,
            HashMap::new(),
            Some(cookie.clone()),
            None,
            Default::default(),
            None,
            Some(author.clone()),
            Some(user.to_string()),
            true,
        )
        .await;
    }
    let highlights = state.instagram.highlights_tray(user, Some(&cookie), &cfg.instagram).await;
    for hl in highlights {
        let url = format!("https://www.instagram.com/stories/highlights/{}/", hl.id);
        queue_url(
            state,
            url,
            None,
            None,
            HashMap::new(),
            Some(cookie.clone()),
            None,
            Default::default(),
            None,
            Some(author.clone()),
            Some(user.to_string()),
            true,
        )
        .await;
    }
    let mgr = state.manager.clone();
    let _ = mgr.run_queued().await;
}

/// Fetch one `/ig/posts` page and queue every post on it that isn't already
/// downloaded. Only the walker calls this; `epoch` is the walker's, so a stale
/// walker whose job was replaced queues nothing.
async fn archive_one_page(
    state: &Arc<AppState>,
    user: &str,
    cursor: Option<&str>,
    epoch: u64,
) -> Option<String> {
    let cfg = state.config.settings.get().await.backends;
    let cookie = state.ig_cookie_for(user).await;
    let (posts, next) = match state
        .instagram
        .profile_posts(user, cookie.as_deref(), &cfg.instagram, cursor)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(%user, error = %e, "archive: /ig/posts page failed");
            return None;
        }
    };
    // Don't re-queue a post that's already downloaded (still on disk) or in
    // flight. A Finished entry whose file was deleted is fair game again.
    let done: std::collections::HashSet<String> = {
        use luedd_core::queue::DownloadStatus as S;
        state
            .store
            .list_entries()
            .await
            .iter()
            .filter(|e| !matches!(e.status, S::Failed | S::Cancelled))
            // A Finished post counts as done only if EVERY item is on disk;
            // a partial (some carousel items missing) gets re-queued.
            .filter(|e| e.status != S::Finished || matches!(entry_on_disk(e), OnDisk::Full))
            .filter_map(|e| ig_shortcode_of(&e.url).map(str::to_string))
            .collect()
    };
    async fn still_running(state: &Arc<AppState>, user: &str, epoch: u64) -> bool {
        matches!(
            state.ig_library.archive_of(user).await,
            Some(j) if j.state == ArchiveState::Running && j.epoch == epoch
        )
    }
    // Paused/discarded while this page was in flight, or mid-page: stop and
    // report the SAME cursor we came in on, so a resume re-fetches this page
    // (the `done` set then skips whatever we already queued).
    let interrupted_cursor = || cursor.map(str::to_string);

    let author = format!("@{user}");
    let mut added = 0u64;
    let mut interrupted = !still_running(state, user, epoch).await;
    for pm in &posts {
        if interrupted {
            break;
        }
        if done.contains(&pm.shortcode) {
            continue;
        }
        if !still_running(state, user, epoch).await {
            interrupted = true;
            break;
        }
        let url = format!("https://www.instagram.com/p/{}/", pm.shortcode);
        if queue_url(
            state,
            url,
            None,
            None,
            HashMap::new(),
            cookie.clone(),
            None,
            Default::default(),
            None,
            Some(author.clone()),
            Some(user.to_string()),
            true,
        )
        .await
        .is_some()
        {
            added += 1;
        }
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    }
    // roll the count forward — but only if this is still our job
    if let Some(mut job) = state.ig_library.archive_of(user).await {
        if job.epoch == epoch {
            job.queued += added;
            job.updated = unix_now();
            let _ = state.ig_library.set_archive(user, Some(job)).await;
        }
    }
    if added > 0 {
        // Kick the semaphore-capped drain for the posts just queued.
        let mgr = state.manager.clone();
        tokio::spawn(async move { let _ = mgr.run_queued().await; });
    }
    if interrupted { interrupted_cursor() } else { next }
}

/// Pause (or un-pause) every not-yet-finished download that belongs to this
/// profile. `pause` aborts running transfers and parks queued ones; `!pause`
/// re-queues the parked ones and kicks each off again.
async fn set_profile_entries_paused(state: &AppState, user: &str, pause: bool) {
    use luedd_core::queue::DownloadStatus as S;
    let author = format!("@{}", user.to_ascii_lowercase());
    let ours = |e: &DownloadEntry| {
        e.author.as_deref().map(|a| a.eq_ignore_ascii_case(&author)) == Some(true)
    };

    if pause {
        // Abort the handful actually transferring (each is one write, but
        // there are at most `max_concurrent` of them)...
        let running: Vec<String> = state
            .store
            .list_entries()
            .await
            .into_iter()
            .filter(|e| ours(e) && e.status == S::Downloading)
            .map(|e| e.id)
            .collect();
        for id in running {
            let _ = state.manager.pause_entry(&id).await;
        }
        // ...and park everything still queued in a SINGLE file write.
        let _ = state
            .store
            .update_where(
                |e| ours(e) && matches!(e.status, S::Queued | S::Downloading),
                |e| e.status = S::Paused,
            )
            .await;
    } else {
        // Un-park in one write, then one semaphore-capped drain.
        let woke = state
            .store
            .update_where(
                |e| ours(e) && e.status == S::Paused,
                |e| {
                    e.status = S::Queued;
                    e.error = None;
                    e.progress = None;
                    e.retry_count = 0;
                    e.next_retry_at = None;
                },
            )
            .await
            .unwrap_or_default();
        if !woke.is_empty() {
            let mgr = state.manager.clone();
            tokio::spawn(async move { let _ = mgr.run_queued().await; });
        }
    }
}

/// Walk every remaining page of a profile, one every ~2 s, until the cursor runs
/// out or the job is paused/replaced.
fn spawn_ig_archiver(state: Arc<AppState>, user: String, epoch: u64) {
    tokio::spawn(async move {
        let key = user.to_ascii_lowercase();
        {
            let mut owners = state.ig_archiving.lock().await;
            match owners.get(&key) {
                Some(&e) if e >= epoch => return, // a same-or-newer walker owns it
                _ => {
                    owners.insert(key.clone(), epoch);
                }
            }
        }
        // True while this walker still owns the slot and the job is ours+running.
        let mine = |state: &Arc<AppState>, key: &str| {
            let (state, key) = (state.clone(), key.to_string());
            async move { state.ig_archiving.lock().await.get(&key) == Some(&epoch) }
        };
        loop {
            if !mine(&state, &key).await {
                return; // superseded by a newer kick — don't touch anything
            }
            let Some(job) = state.ig_library.archive_of(&user).await else { break };
            if job.state != ArchiveState::Running || job.epoch != epoch {
                break; // paused / replaced
            }
            let cursor = job.cursor.clone();
            let next = archive_one_page(&state, &user, cursor.as_deref(), epoch).await;

            let Some(mut job) = state.ig_library.archive_of(&user).await else { break };
            if job.epoch != epoch {
                return; // replaced during the page — leave the new job alone
            }
            job.page += 1;
            job.cursor = next.clone();
            job.updated = unix_now();
            if job.state == ArchiveState::Running && (next.is_none() || job.scope == "recent") {
                job.state = ArchiveState::Done;
                job.cursor = None;
            }
            let stop = job.state != ArchiveState::Running;
            let _ = state.ig_library.set_archive(&user, Some(job)).await;
            if stop {
                break;
            }
            // Slow cadence: IG rate-limits the timeline query hard, and the
            // viewer shares it. The page cache (300 s) covers Load-more anyway.
            tokio::time::sleep(std::time::Duration::from_secs(6)).await;
        }
        // release the slot only if we still hold it
        let mut owners = state.ig_archiving.lock().await;
        if owners.get(&key) == Some(&epoch) {
            owners.remove(&key);
        }
    });
}

#[derive(Debug, Deserialize)]
struct ArchiveStateReq {
    username: String,
}

/// The archive roll-up the viewer and the main window render from: job progress
/// plus each caught post's download status.
async fn ig_archive_state(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<ArchiveStateReq>,
) -> Json<serde_json::Value> {
    let user = q.username.trim().trim_start_matches('@').to_string();
    let job = state.ig_library.archive_of(&user).await;

    // An unfinished job whose post-count never got filled (the one-shot fetch at
    // start failed / it predates that field) shows a meaningless bar. Refill it
    // once in the background — guarded so repeated polls don't spam Instagram.
    if let Some(j) = &job {
        if j.total == 0
            && j.state != ArchiveState::Done
            && state.ig_archiving.lock().await.get(&format!("total:{}", user.to_ascii_lowercase())).is_none()
        {
            let st = state.clone();
            let u = user.clone();
            tokio::spawn(async move {
                let guard_key = format!("total:{}", u.to_ascii_lowercase());
                st.ig_archiving.lock().await.insert(guard_key.clone(), 0);
                let cfg = st.config.settings.get().await.backends;
                let ck = st.ig_cookie(None).await;
                let n = st.instagram.profile_header(&u, ck.as_deref(), &cfg.instagram).await.post_count;
                if n > 0 {
                    if let Some(mut jj) = st.ig_library.archive_of(&u).await {
                        if jj.total == 0 {
                            jj.total = n;
                            let _ = st.ig_library.set_archive(&u, Some(jj)).await;
                        }
                    }
                }
                st.ig_archiving.lock().await.remove(&guard_key);
            });
        }
    }

    let entries = state.store.list_entries().await;
    let (mut done, mut active, mut failed, mut paused, mut partial) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut seen = std::collections::HashSet::new();
    let user_lc = user.to_ascii_lowercase();
    for e in &entries {
        if !ig_entry_belongs_to(e, &user_lc) {
            continue;
        }
        let Some(sc) = ig_shortcode_of(&e.url).map(str::to_string) else { continue };
        if !seen.insert(sc.clone()) {
            continue;
        }
        match ig_post_status(&entries, &sc) {
            Some("done") => done.push(sc),
            Some("partial") => partial.push(sc),
            Some("failed") => failed.push(sc),
            Some("paused") => paused.push(sc),
            Some(_) => active.push(sc),
            None => {}
        }
    }

    let job_json = job.map(|j| {
        serde_json::json!({
            "state": match j.state {
                ArchiveState::Running => "running",
                ArchiveState::Paused => "paused",
                ArchiveState::Done => "done",
            },
            "page": j.page,
            "total": j.total,
            "queued": j.queued,
            "has_more": j.cursor.is_some(),
        })
    });

    Json(serde_json::json!({
        "job": job_json,
        "done": done,
        "active": active,
        "failed": failed,
        "paused": paused,
        "partial": partial,
    }))
}

/// Posts of this account that are already on disk — so the viewer can show them
/// straight from local files without waiting on (a possibly throttled)
/// `/ig/posts`.
async fn ig_downloaded(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<ArchiveStateReq>,
) -> Json<serde_json::Value> {
    let user = q.username.trim().trim_start_matches('@').to_ascii_lowercase();
    let author = format!("@{user}");
    let img_ext = ["jpg", "jpeg", "png", "webp", "gif", "bmp"];
    let vid_ext = ["mp4", "mov", "mkv", "webm", "m4v"];

    let mut posts = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut backfill: Vec<String> = Vec::new();
    for e in state.store.list_entries().await {
        use luedd_core::queue::DownloadStatus as S;
        if e.status != S::Finished {
            continue;
        }
        if !ig_entry_belongs_to(&e, &user) {
            continue;
        }
        // Attributed by path/URL but the author tag is missing/stale — fix it so
        // the archive view counts it and future reads are cheap.
        if e.author.as_deref().map(|a| a.eq_ignore_ascii_case(&author)) != Some(true) {
            backfill.push(e.id.clone());
        }
        let Some(sc) = ig_shortcode_of(&e.url).map(str::to_string) else { continue };
        if !seen.insert(sc.clone()) {
            continue;
        }

        // Prefer whatever is actually in the entry's own folder (carousels,
        // profile dumps), else the single dest + any extra files.
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        if let Some(dir) = &e.out_dir {
            if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
                while let Ok(Some(ent)) = rd.next_entry().await {
                    if ent.path().is_file() {
                        files.push(ent.path());
                    }
                }
            }
        }
        if files.is_empty() {
            files.push(e.dest.clone());
            files.extend(e.extra_files.iter().cloned());
        }
        files.retain(|p| p.is_file());
        if files.is_empty() {
            continue;
        }
        files.sort();
        let ext_of = |p: &std::path::Path| {
            p.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase()
        };
        let is_video = files.iter().any(|p| vid_ext.contains(&ext_of(p).as_str()));
        let files: Vec<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let thumb = files
            .iter()
            .find(|f| {
                img_ext.contains(
                    &std::path::Path::new(f)
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str(),
                )
            })
            .cloned();
        posts.push(serde_json::json!({
            "shortcode": sc,
            "url": e.url,
            "is_video": is_video,
            "files": files,
            "thumb": thumb,
        }));
    }
    if !backfill.is_empty() {
        let _ = state
            .store
            .update_where(|e| backfill.contains(&e.id), |e| e.author = Some(author.clone()))
            .await;
    }
    Json(serde_json::json!({ "posts": posts }))
}

/// Stream a local downloaded file to the viewer webview — only files that live
/// under the configured download directory. Supports a single `Range` so a
/// `<video>` can seek without pulling the whole file.
async fn ig_file(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> axum::response::Response {
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    // Per-response cap for a ranged (video-seek) request; a whole small file is
    // sent in one 200 so an <img> isn't truncated.
    const CHUNK: u64 = 8 * 1024 * 1024;
    const WHOLE_MAX: u64 = 32 * 1024 * 1024;

    let Some(raw) = q.get("path") else {
        return (StatusCode::BAD_REQUEST, "missing path").into_response();
    };
    let dl_dir = state.config.settings.get().await.download_dir;
    let (Ok(want), Ok(root)) = (std::path::Path::new(raw).canonicalize(), dl_dir.canonicalize())
    else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    if !want.starts_with(&root) {
        return (StatusCode::FORBIDDEN, "outside the download folder").into_response();
    }
    let total = match tokio::fs::metadata(&want).await {
        Ok(m) if m.is_file() => m.len(),
        _ => return (StatusCode::NOT_FOUND, "not found").into_response(),
    };

    // `Range: bytes=<start>-<end?>`
    let req_range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes="))
        .and_then(|v| {
            let (a, b) = v.split_once('-')?;
            let start: u64 = a.trim().parse().ok()?;
            let end = b.trim();
            let end = if end.is_empty() { None } else { Some(end.parse::<u64>().ok()?) };
            Some((start, end))
        });
    let last = total.saturating_sub(1);
    let (start, end) = match req_range {
        Some((s, e)) => (s, e.unwrap_or(last).min(s + CHUNK - 1).min(last)),
        None if total <= WHOLE_MAX => (0, last),
        None => (0, (CHUNK - 1).min(last)),
    };
    if start >= total {
        return (StatusCode::RANGE_NOT_SATISFIABLE, "").into_response();
    }
    let len = end + 1 - start;

    let Ok(mut f) = tokio::fs::File::open(&want).await else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    if f.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "seek").into_response();
    }
    let mut buf = Vec::with_capacity(len as usize);
    if f.take(len).read_to_end(&mut buf).await.is_err() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "read").into_response();
    }

    let ct = match want.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        _ => "application/octet-stream",
    };
    let partial = req_range.is_some() || len < total;
    let status = if partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK };
    let mut resp = axum::response::Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, ct)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, len.to_string());
    if partial {
        resp = resp.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}"));
    }
    resp.body(axum::body::Body::from(buf)).unwrap().into_response()
}

/// Proxy an Instagram CDN image through the server so the viewer webview gets it
/// with a proper `Referer` (IG's CDN hotlink-blocks a `tauri://` origin).
async fn ig_img(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Some(url) = q.get("u") else {
        return (axum::http::StatusCode::BAD_REQUEST, "missing u").into_response();
    };
    if !url.contains("cdninstagram.com") && !url.contains("fbcdn.net") {
        return (axum::http::StatusCode::FORBIDDEN, "not an IG CDN url").into_response();
    }
    const LONG_CACHE: &str = "public, max-age=604800, immutable";

    if let Some((b, ct)) = state.ig_img_cache.lock().await.get(url).cloned() {
        return (
            [(axum::http::header::CONTENT_TYPE, ct), (axum::http::header::CACHE_CONTROL, LONG_CACHE.to_string())],
            b,
        )
            .into_response();
    }

    let cookie = state.ig_cookie(None).await;
    let opts = luedd_net::RequestOptions {
        headers: HashMap::from([
            ("User-Agent".to_string(), FALLBACK_UA.to_string()),
            ("Referer".to_string(), "https://www.instagram.com/".to_string()),
        ]),
        cookies: cookie,
        byte_range: None,
    };
    match state.manager.http_client().get_response(url, &opts).await {
        Ok(resp) if resp.status().is_success() => {
            let ct = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("image/jpeg")
                .to_string();
            match resp.bytes().await {
                Ok(b) => {
                    // memoise (bounded — crude evict when full)
                    if b.len() < 4 * 1024 * 1024 {
                        let mut c = state.ig_img_cache.lock().await;
                        if c.len() >= 256 {
                            let drop: Vec<String> = c.keys().take(64).cloned().collect();
                            for k in drop {
                                c.remove(&k);
                            }
                        }
                        c.insert(url.clone(), (b.clone(), ct.clone()));
                    }
                    (
                        [(axum::http::header::CONTENT_TYPE, ct), (axum::http::header::CACHE_CONTROL, LONG_CACHE.to_string())],
                        b,
                    )
                        .into_response()
                }
                Err(_) => (axum::http::StatusCode::BAD_GATEWAY, "read failed").into_response(),
            }
        }
        _ => (axum::http::StatusCode::BAD_GATEWAY, "fetch failed").into_response(),
    }
}

async fn focus_main(State(state): State<Arc<AppState>>) -> &'static str {
    if let Some(tx) = &state.config.on_focus_request {
        let _ = tx.send(());
    }
    "ok"
}

async fn ignored(State(state): State<Arc<AppState>>, _body: Bytes) -> Json<SyncResponse> {
    Json(default_sync_response(video_list(&state).await))
}

async fn download(State(state): State<Arc<AppState>>, body: Bytes) -> Json<SyncResponse> {
    let body: DownloadRequest = match serde_json::from_slice(&body) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, "malformed /download payload from extension");
            return Json(default_sync_response(video_list(&state).await));
        }
    };
    if let Some(c) = &body.cookie {
        state.remember_host_cookie(&body.url, c).await;
    }
    let _ = queue_url(&state, body.url, body.filename, None, flatten_headers(body.request_headers, body.user_agent), body.cookie, None, Default::default(), None, None, None, false).await;
    Json(default_sync_response(video_list(&state).await))
}

async fn media(State(state): State<Arc<AppState>>, body: Bytes) -> Json<SyncResponse> {
    let req = match serde_json::from_slice::<MediaRequest>(&body) {
        Ok(req) => req,
        Err(e) => {
            tracing::warn!(error = %e, "malformed /media payload from extension");
            return Json(default_sync_response(video_list(&state).await));
        }
    };
    let is_magnet = req.url.starts_with("magnet:");
    if let Some(c) = &req.cookie {
        state.remember_host_cookie(&req.url, c).await;
        if let Some(t) = &req.tab_url {
            state.remember_host_cookie(t, c).await;
        }
    }
    // Passive media detections respect the monitoring toggle; an explicit
    // magnet-link click from the content script always goes through.
    if !is_magnet && !MONITORING.load(Ordering::Relaxed) {
        return Json(default_sync_response(video_list(&state).await));
    }
    // Media requests fired by a page a plugin owns (Instagram thumbnails,
    // a yt-dlp watch page's HLS/ad requests) are noise — the page detection is
    // the download. Drop them; keep the page instead. (Never applies to a
    // magnet — a magnet is not a page-host media request.)
    let page_hosts = state.registry.page_hosts();
    if !is_magnet && req.tab_url.as_deref().map(|u| is_page_host(u, &page_hosts)).unwrap_or(false) {
        return Json(default_sync_response(video_list(&state).await));
    }

    let mut new_item = None;
    let cfg = state.config.settings.get().await.backends;
    let provider = luedd_core::backend::provider_label(state.registry.quick_id(&req.url, &cfg)).to_string();
    let mut detected = state.detected.lock().await;
    if !detected.iter().any(|m| m.url == req.url) {
        let id = format!("v{}", state.next_id.fetch_add(1, Ordering::Relaxed));
        tracing::info!(url = %req.url, %id, is_magnet, "detected media from browser extension");
        let ct = first_header(&req.response_headers, "content-type");
        let is_image = looks_like_image(ct, &req.url);
        // For a magnet, show its name as the panel's primary line (not the
        // page it was on) and flag it as a torrent.
        let kind_hint = if is_magnet {
            Some("torrent".to_string())
        } else {
            kind_from_content_type(ct).map(str::to_string)
        };
        new_item = Some(to_video_list_item(
            &id,
            &req.url,
            if is_magnet { None } else { req.tab_url.as_deref() },
            req.file.as_deref(),
            req.tab_url.as_deref(),
            is_image,
            false,
            &provider,
            kind_hint.as_deref(),
        ));
        if let Some(item) = &new_item {
            if let Some(tx) = &state.config.on_new_detection {
                let _ = tx.send(item.clone());
            }
        }
        detected.push(DetectedMedia {
            id,
            url: req.url,
            tab_url: req.tab_url.clone().or_else(|| req.file.clone()),
            page_title: req.file,
            page_url: req.tab_url,
            request_headers: req.request_headers,
            cookie: req.cookie,
            user_agent: req.user_agent,
            is_image,
            is_page: false,
            kind_hint,
            provider,
        });
    }
    drop(detected);
    Json(sync_response(video_list(&state).await, new_item))
}

async fn vid(State(state): State<Arc<AppState>>, body: Bytes) -> Json<SyncResponse> {
    let queued = if let Ok(req) = serde_json::from_slice::<VidRequest>(&body) {
        let found = {
            let detected = state.detected.lock().await;
            detected.iter().find(|m| m.id == req.vid).cloned()
        };
        match found {
            Some(media) => {
                if media.provider == "yt-dlp" && media.is_page {
                    let st = state.clone();
                    let (u, t) = (media.url.clone(), media.page_title.clone());
                    tokio::spawn(async move { record_yt_catch(&st, &u, t).await });
                }
                let flat_headers = flatten_headers(media.request_headers.clone(), media.user_agent.clone());
                let cached = state
                    .preview_cache
                    .lock()
                    .await
                    .get(&media.url)
                    .cloned()
                    .flatten()
                    .map(|(data_url, kind)| (data_url, kind.to_string()));
                let had_preview = cached.is_some();
                let entry_id = queue_url(
                    &state,
                    media.url.clone(),
                    None,
                    media.page_title.clone(),
                    flat_headers,
                    media.cookie.clone(),
                    req.quality,
                    Default::default(),
                    cached,
                    None,
                    None,
                    false,
                )
                .await;

                // Nothing cached yet (the panel row was never scrolled into
                // view): generate the thumbnail in the background and attach it
                // to the entry, so the list still gets a preview before the
                // file lands on disk.
                if !had_preview {
                    if let Some(entry_id) = entry_id {
                        let state = state.clone();
                        tokio::spawn(async move {
                            let ctx = preview_ctx_for(&media);
                            let client = state.manager.http_client();
                            if let Ok((data_url, kind)) = build_preview(&state, &client, &media.url, &ctx).await {
                                state
                                    .preview_cache
                                    .lock()
                                    .await
                                    .insert(media.url.clone(), Some((data_url.clone(), kind)));
                                state
                                    .store
                                    .update_entry(&entry_id, |e| {
                                        e.preview = Some(data_url);
                                        e.preview_kind = Some(kind.to_string());
                                    })
                                    .await
                                    .ok();
                            }
                        });
                    }
                }
                Some(true)
            }
            None => {
                tracing::warn!(vid = %req.vid, "popup clicked an unknown/expired video id");
                Some(false)
            }
        }
    } else {
        None
    };
    let mut resp = default_sync_response(video_list(&state).await);
    resp.vid_queued = queued;
    Json(resp)
}

async fn probe_quality(State(state): State<Arc<AppState>>, body: Bytes) -> Json<SyncResponse> {
    let Ok(req) = serde_json::from_slice::<ProbeQualityRequest>(&body) else {
        return Json(default_sync_response(video_list(&state).await));
    };
    let found = {
        let detected = state.detected.lock().await;
        detected.iter().find(|m| m.id == req.vid).cloned()
    };
    let Some(media) = found else {
        tracing::warn!(vid = %req.vid, "probe-quality for an unknown/expired video id");
        return Json(default_sync_response(video_list(&state).await));
    };

    if let Some(cached) = state.quality_cache.lock().await.get(&media.url).cloned() {
        let mut resp = default_sync_response(video_list(&state).await);
        resp.quality_variants = Some(cached);
        return Json(resp);
    }

    let ctx = RequestContext {
        headers: flatten_headers(media.request_headers, media.user_agent),
        cookie: media.cookie,
    };

    // Progressive files have no alternate renditions to choose - don't spend a
    // request finding that out.
    let variants = if PROGRESSIVE_EXTS.iter().any(|e| url_ends_with(&media.url, e)) {
        Vec::new()
    } else {
        // Whichever backend claims the URL probes it. A streaming URL carrying
        // auth tokens or no ".m3u8"/".mpd" suffix is sniffed inside `resolve`.
        let cfg = state.config.settings.get().await.backends;
        let backend = state.registry.resolve(&media.url, &ctx, &cfg).await;
        match backend.probe_qualities(&probe_req(media.url.clone(), ctx.clone(), cfg)).await {
            Ok(variants) => variants,
            // not cached, so the next click tries again
            Err(e) => {
                tracing::warn!(url = %media.url, error = %e, "quality probe failed");
                let mut resp = default_sync_response(video_list(&state).await);
                resp.quality_error = Some(e.downcast::<luedd_core::backend::ProbeFailure>().unwrap_or_else(|e| {
                    luedd_core::backend::ProbeFailure {
                        title: "Qualities unavailable",
                        message: "L\u{fc}dd could not read this stream.",
                        action: None,
                        detail: e.to_string(),
                    }
                }));
                return Json(resp);
            }
        }
    };

    state.quality_cache.lock().await.insert(media.url.clone(), variants.clone());
    let mut resp = default_sync_response(video_list(&state).await);
    resp.quality_variants = Some(variants);
    Json(resp)
}

/// Cap on bytes pulled for an image thumbnail.
const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
/// Cap on bytes pulled for a PDF preview (the client renders page 1 in a small
/// embed; whole-file is what a data: URL needs).
const MAX_PDF_BYTES: u64 = 16 * 1024 * 1024;
/// Cap on an ffmpeg-produced thumbnail frame.
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// How much of a progressive video/audio file to pull (via the Chrome-emulated
/// client) and pipe into ffmpeg for a frame. Enough for a faststart mp4's moov
/// atom + a keyframe; if the moov is at the tail, we fall back to letting ffmpeg
/// fetch the URL itself. Kept small so the preview lands in a couple of seconds.
const MAX_FFMPEG_INPUT_BYTES: usize = 3 * 1024 * 1024;
/// When the small prefix can't be decoded (non-faststart mp4, or the host
/// rejects ffmpeg's own fetch), pull up to this much of the file through the
/// emulated client and decode from bytes. Bounded so a handful of concurrent
/// previews can't blow memory.
const MAX_PROGRESSIVE_FETCH_BYTES: usize = 64 * 1024 * 1024;
/// Hard ceiling on a single ffmpeg thumbnail attempt.
const FFMPEG_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(12);
/// Sent to ffmpeg when the detection captured no User-Agent, so CDNs that reject
/// ffmpeg's default `Lavf/*` UA still serve the segment/frame.
const FALLBACK_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/137.0.0.0 Safari/537.36";

const PROGRESSIVE_EXTS: &[&str] =
    &["mp4", "m4v", "m4a", "webm", "mkv", "mov", "ts", "mp3", "aac", "flac", "ogg", "opus", "wav", "avi", "flv"];

/// Generate an inline preview for a detected item, using the detection's
/// captured headers/cookies so auth- or hotlink-protected media still renders.
///
/// - images (svg/png/jpg/gif/webp/bmp/ico/avif/…) -> fetched as a data URL
/// - PDFs -> fetched (capped) as a data URL for the client to embed
/// - anything ffmpeg can demux (mp4/mkv/webm/mov/ts/avi/flv, HLS .m3u8, DASH
///   .mpd, and audio with cover art) -> a single decoded frame as a JPEG
///
/// Results (including "nothing to show") are memoised per URL.
async fn preview(State(state): State<Arc<AppState>>, body: Bytes) -> Json<SyncResponse> {
    let Ok(req) = serde_json::from_slice::<PreviewRequest>(&body) else {
        return Json(default_sync_response(video_list(&state).await));
    };
    let found = {
        let detected = state.detected.lock().await;
        detected.iter().find(|m| m.id == req.vid).cloned()
    };
    let Some(media) = found else {
        tracing::warn!(vid = %req.vid, "preview for an unknown/expired video id");
        return Json(default_sync_response(video_list(&state).await));
    };

    {
        let cache = state.preview_cache.lock().await;
        let hit = cache.get(&media.url).or_else(|| cache.get(&canonical_page_url(&media.url))).cloned();
        if let Some(cached) = hit {
            return Json(preview_response(video_list(&state).await, cached));
        }
    }

    let client = state.manager.http_client();
    let ctx = preview_ctx_for(&media);

    // Page detections (a yt-dlp watch page etc) point at an HTML page, not a
    // media file - fetching that would just 413. Ask the backend for a
    // thumbnail image URL instead (yt-dlp `-J` provides one).
    if is_page_host(&media.url, &state.registry.page_hosts()) {
        // Fast path for YouTube/youtu.be: the thumbnail URL is deterministic
        // from the video ID — skip yt-dlp entirely.
        let fast_thumb = yt_caught_of(&media.url, None).and_then(|(_, c)| c.thumbnail);
        let cfg = state.config.settings.get().await.backends;
        let backend = state.registry.resolve(&media.url, &ctx, &cfg).await;
        let result = match fast_thumb {
            Some(thumb_url) => fetch_image_data_url(&client, &thumb_url)
                .await
                .map(|(url, _)| (url, "image")),
            None => match backend.thumbnail(&probe_req(media.url.clone(), ctx.clone(), cfg)).await {
                Ok(Some((thumb_url, square))) => fetch_image_data_url(&client, &thumb_url)
                    .await
                    .map(|(url, _)| (url, if square { "square" } else { "image" })),
                _ => None,
            },
        };
        // IG's API couldn't do it (throttled, expired story): use what the
        // browser showed, else the account's stored avatar over a blank tile.
        let from_api = result.is_some();
        let browser_thumb = state.page_thumbs.lock().await.get(&canonical_page_url(&media.url)).cloned();
        let result = match result {
            Some(r) => Some(r),
            None if browser_thumb.is_some() => browser_thumb,
            None => match ig_caught_of(&media.url).and_then(|(account, _)| account) {
                Some(acct) => {
                    let avatar = state
                        .ig_library
                        .snapshot()
                        .await
                        .accounts
                        .get(&acct.trim_start_matches('@').to_ascii_lowercase())
                        .and_then(|a| a.avatar_url.clone());
                    match avatar {
                        Some(u) => fetch_image_data_url(&client, &u).await.map(|(url, _)| (url, "square")),
                        None => None,
                    }
                }
                None => None,
            },
        };
        // Cache only what the API produced; a fallback must not stick once the
        // API recovers. The backend already rate-limits its own retries.
        if from_api {
            state.preview_cache.lock().await.insert(media.url.clone(), result.clone());
        }
        return Json(preview_response(video_list(&state).await, result));
    }

    match build_preview(&state, &client, &media.url, &ctx).await {
        Ok(p) => {
            state.preview_cache.lock().await.insert(media.url.clone(), Some(p.clone()));
            Json(preview_response(video_list(&state).await, Some(p)))
        }
        Err(reason) => {
            tracing::warn!(url = %media.url, %reason, "no preview available");
            // Don't cache the miss — a later scroll-into-view retries.
            let mut resp = default_sync_response(video_list(&state).await);
            resp.preview_error = Some(reason);
            Json(resp)
        }
    }
}

fn is_page_host(url: &str, page_hosts: &[String]) -> bool {
    let Some(host) = url
        .split_once("://")
        .and_then(|(_, r)| r.split(['/', '?', '#']).next())
        .map(|h| h.split(':').next().unwrap_or(h).to_ascii_lowercase())
    else {
        return false;
    };
    page_hosts.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

/// Build a request context for fetching a detection's media/preview. Firefox's
/// webRequest can't expose Referer/User-Agent (no `extraHeaders`), and private
/// windows hide cookies - so the captured headers are often bare and hosts
/// behind Cloudflare reject the fetch. Backfill a plausible Referer from the
/// page the media was detected on, and a browser UA.
fn preview_ctx_for(media: &DetectedMedia) -> RequestContext {
    let mut headers = flatten_headers(media.request_headers.clone(), media.user_agent.clone());
    if !headers.keys().any(|k| k.eq_ignore_ascii_case("referer")) {
        if let Some(page) = media.page_url.as_deref().or(media.tab_url.as_deref()) {
            let referer = page
                .split_once("://")
                .and_then(|(scheme, rest)| rest.split('/').next().map(|host| format!("{scheme}://{host}/")))
                .unwrap_or_else(|| page.to_string());
            headers.insert("Referer".to_string(), referer);
        }
    }
    if !headers.keys().any(|k| k.eq_ignore_ascii_case("user-agent")) {
        headers.insert("User-Agent".to_string(), FALLBACK_UA.to_string());
    }
    RequestContext { headers, cookie: media.cookie.clone() }
}

fn preview_response(video_list: Vec<VideoListItem>, preview: Option<Preview>) -> SyncResponse {
    let mut resp = default_sync_response(video_list);
    if let Some((data_url, kind)) = preview {
        resp.preview_data_url = Some(data_url);
        resp.preview_kind = Some(kind.to_string());
    }
    resp
}

/// Fetch a plain image URL (a yt-dlp thumbnail, a public CDN image) and return
/// it as a data URL. No cookies/headers - these are public.
async fn fetch_image_data_url(client: &HttpClient, url: &str) -> Option<Preview> {
    let ctx = RequestContext::default();
    let mut resp = client.get_response(url, &ctx.to_options(Some((0, MAX_IMAGE_BYTES)))).await.ok()?;
    if !(resp.status().is_success() || resp.status().as_u16() == 206) {
        return None;
    }
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase())
        .filter(|s| s.starts_with("image/"))
        .unwrap_or_else(|| "image/jpeg".to_string());
    let bytes = read_capped(&mut resp, MAX_IMAGE_BYTES as usize).await?;
    if bytes.is_empty() {
        return None;
    }
    Some((data_url(&ct, &bytes), "image"))
}

async fn build_preview(
    state: &AppState,
    client: &HttpClient,
    url: &str,
    ctx: &RequestContext,
) -> Result<Preview, String> {
    // One request through the Chrome-emulated client. Its headers classify the
    // target; its body feeds whichever path applies.
    let mut response = match client.get_response(url, &ctx.to_options(Some((0, MAX_PDF_BYTES)))).await {
        Ok(r) => Some(r),
        Err(e) => {
            tracing::warn!(%url, error = %e, "preview: initial request failed");
            None
        }
    };
    let mut fetch_err = response
        .is_none()
        .then(|| "couldn't reach the media host".to_string());
    let mut content_type = String::new();
    if let Some(r) = response.as_ref() {
        let status = r.status();
        let ct = r
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase())
            .unwrap_or_default();
        tracing::debug!(%url, %status, content_type = %ct, "preview: got response");
        if status.is_success() || status.as_u16() == 206 {
            content_type = ct;
        } else {
            tracing::warn!(%url, %status, "preview: non-success response");
            fetch_err = Some(format!("media host returned HTTP {}", status.as_u16()));
            response = None;
        }
    }

    // Images and PDFs render directly as a data URL.
    if let Some(resp) = response.as_mut() {
        if content_type.starts_with("image/") {
            return read_capped(resp, MAX_IMAGE_BYTES as usize)
                .await
                .filter(|b| !b.is_empty())
                .map(|b| (data_url(&content_type, &b), "image"))
                .ok_or_else(|| "image body was empty".to_string());
        }
        if is_pdf(&content_type, url) {
            return read_capped(resp, MAX_PDF_BYTES as usize)
                .await
                .filter(|b| !b.is_empty())
                .map(|b| (data_url("application/pdf", &b), "pdf"))
                .ok_or_else(|| "PDF body was empty".to_string());
        }
    }

    let _slot = state.ffmpeg_slots.acquire().await.map_err(|_| "preview worker unavailable".to_string())?;

    // Progressive video/audio: pull a prefix ourselves (past the CDN) and decode
    // it. If that yields nothing (e.g. a non-faststart mp4 with a trailing moov),
    // fall through to a bounded full fetch, then to ffmpeg opening the URL.
    let progressive = content_type.starts_with("video/")
        || content_type.starts_with("audio/")
        || PROGRESSIVE_EXTS.iter().any(|e| url_ends_with(url, e));
    if progressive {
        if let Some(resp) = response.as_mut() {
            match read_capped(resp, MAX_FFMPEG_INPUT_BYTES).await {
                Some(head) if !head.is_empty() => {
                    if let Some(frame) = ffmpeg_frame_from_bytes(&head).await {
                        return Ok((data_url("image/jpeg", &frame), "video"));
                    }
                    tracing::warn!(%url, prefix_bytes = head.len(), "preview: ffmpeg could not decode the fetched prefix");
                }
                other => tracing::warn!(%url, empty = other.is_none(), "preview: could not read a video prefix"),
            }
        } else {
            tracing::warn!(%url, "preview: progressive by url but no usable response to read");
        }
    }
    drop(response);

    // Prefix decode failed (non-faststart mp4 with a tail moov) or the host
    // rejects ffmpeg's own fetch (Cloudflare TLS fingerprint). Pull the file —
    // bounded — through the emulated client and decode from bytes.
    if progressive {
        match client.get_response(url, &ctx.to_options(None)).await {
            Ok(mut full) => {
                let st = full.status();
                if st.is_success() {
                    match read_capped(&mut full, MAX_PROGRESSIVE_FETCH_BYTES).await {
                        Some(bytes) if !bytes.is_empty() => {
                            if let Some(frame) = ffmpeg_frame_from_bytes(&bytes).await {
                                return Ok((data_url("image/jpeg", &frame), "video"));
                            }
                            tracing::warn!(%url, bytes = bytes.len(), "preview: ffmpeg could not decode the full fetch");
                            fetch_err = Some(format!(
                                "downloaded {} MB but ffmpeg found no decodable video",
                                bytes.len() / 1_048_576
                            ));
                        }
                        _ => fetch_err = Some("media body was empty".to_string()),
                    }
                } else {
                    fetch_err = Some(format!("media host returned HTTP {}", st.as_u16()));
                }
            }
            Err(e) => {
                tracing::warn!(%url, error = %e, "preview: full fetch failed");
                fetch_err = Some("couldn't download the media for a thumbnail".to_string());
            }
        }
    }

    // HLS: fetch the playlist and one segment ourselves, through the
    // Chrome-emulated client, so Cloudflare-gated hosts (which reject ffmpeg's
    // TLS fingerprint even with the cf_clearance cookie) still preview. Match on
    // the Content-Type too — a stream URL is often `…/api/stream?t=…` with no
    // `.m3u8` suffix.
    if url_ends_with(url, "m3u8") || content_type.contains("mpegurl") {
        if let Some(seg) = hls_first_segment_bytes(client, ctx, url).await {
            if let Some(frame) = ffmpeg_frame_from_bytes(&seg).await {
                return Ok((data_url("image/jpeg", &frame), "video"));
            }
            fetch_err = Some("could not decode the first HLS segment".to_string());
        } else {
            fetch_err = Some("could not fetch the HLS playlist / a segment".to_string());
        }
    }

    // Last resort (DASH, or HLS the above couldn't handle): ffmpeg opens the URL
    // directly with the detection's headers.
    match ffmpeg_frame_from_url(url, ctx).await {
        Some(frame) => Ok((data_url("image/jpeg", &frame), "video")),
        None => Err(fetch_err.unwrap_or_else(|| "no decodable video frame in this source".to_string())),
    }
}

/// Pull an HLS playlist and its first segment (init segment prepended for fMP4,
/// AES-128 decrypted, TS-disguise stripped) via the emulated client, ready to
/// pipe into ffmpeg.
async fn hls_first_segment_bytes(client: &HttpClient, ctx: &RequestContext, url: &str) -> Option<Vec<u8>> {
    use luedd_media::hls::{parse_master_playlist, parse_media_playlist};

    let text = client.get_text(url, &ctx.to_options(None)).await.ok()?;

    // Resolve a media playlist: follow the lowest-bitrate variant of a master.
    let (media_text, media_url) = if text.contains("#EXT-X-STREAM-INF") {
        let lines: Vec<&str> = text.lines().collect();
        let containers = parse_master_playlist(&lines, url).ok()?;
        let best = containers.iter().min_by_key(|c| {
            c.attributes.get("BANDWIDTH").and_then(|b| b.parse::<u64>().ok()).unwrap_or(u64::MAX)
        })?;
        let variant = best.video_playlist.as_ref().or(best.audio_playlist.as_ref())?.clone();
        let vt = client.get_text(variant.as_str(), &ctx.to_options(None)).await.ok()?;
        (vt, variant.to_string())
    } else {
        (text, url.to_string())
    };

    let lines: Vec<&str> = media_text.lines().collect();
    let playlist = parse_media_playlist(&lines, &media_url).ok()?;

    // Key (if the stream is AES-128 encrypted).
    let mut key_cache: Option<Vec<u8>> = None;
    if let Some(seg) = playlist.media_segments.iter().find(|s| s.key_url.is_some()) {
        let key_url = seg.key_url.clone()?;
        key_cache = client.get_bytes(key_url.as_str(), &ctx.to_options(None)).await.ok();
    }

    let fetch_one = |segment: &luedd_media::hls::HlsMediaSegment| {
        let opts = ctx.to_options(segment.byte_range);
        let url = segment.url.to_string();
        let key = segment.key_url.as_ref().and_then(|_| key_cache.clone());
        let iv = segment.iv;
        async move {
            let raw = client.get_bytes(&url, &opts).await.ok()?;
            let payload = match (key, iv) {
                (Some(k), Some(iv)) => luedd_media::crypto::decrypt_segment(&raw, &k, &iv).ok()?,
                _ => luedd_media::disguise::extract_ts_payload(&raw).to_vec(),
            };
            Some(payload)
        }
    };

    let mut out = Vec::new();
    let mut media_taken = 0;
    for segment in playlist.media_segments.iter() {
        if segment.is_init_segment {
            out.extend_from_slice(&fetch_one(segment).await?);
            continue;
        }
        out.extend_from_slice(&fetch_one(segment).await?);
        media_taken += 1;
        if media_taken >= 1 || out.len() >= MAX_FFMPEG_INPUT_BYTES {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn is_pdf(content_type: &str, url: &str) -> bool {
    content_type == "application/pdf"
        || (matches!(content_type, "application/octet-stream" | "") && url_ends_with(url, "pdf"))
}

/// Read at most `cap` bytes of a response body. Returns None on a read error.
async fn read_capped(response: &mut luedd_net::wreq::Response, cap: usize) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    while buf.len() < cap {
        match response.chunk().await {
            Ok(Some(chunk)) => buf.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(_) => return None,
        }
    }
    buf.truncate(cap);
    Some(buf)
}

fn url_ends_with(url: &str, ext: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('.').next().map(|e| e.eq_ignore_ascii_case(ext)).unwrap_or(false)
}

/// Decode one frame from bytes already in hand (a media-file prefix or an HLS
/// segment). The bytes are written to a temp file rather than piped, because a
/// pipe isn't seekable and many mp4s keep their moov atom at the tail.
async fn ffmpeg_frame_from_bytes(input: &[u8]) -> Option<Vec<u8>> {
    let tmp = std::env::temp_dir().join(format!(
        "luedd-prev-{}-{}.bin",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
    ));
    if tokio::fs::write(&tmp, input).await.is_err() {
        return None;
    }

    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.kill_on_drop(true);
    cmd.args([
        "-hide_banner", "-loglevel", "error", "-nostdin",
        "-i", &tmp.to_string_lossy(),
        "-frames:v", "1",
        "-vf", "scale='min(400,iw)':-2",
        "-f", "image2", "-vcodec", "mjpeg", "-q:v", "4",
        "pipe:1",
    ]);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out = match cmd.spawn() {
        Ok(child) => tokio::time::timeout(FFMPEG_TIMEOUT, child.wait_with_output()).await.ok().and_then(|r| r.ok()),
        Err(_) => None,
    };
    tokio::fs::remove_file(&tmp).await.ok();

    let out = out?;
    (out.status.success() && !out.stdout.is_empty() && out.stdout.len() <= MAX_FRAME_BYTES).then_some(out.stdout)
}

/// Let ffmpeg open the URL itself (HLS/DASH, or media the prefix decode missed),
/// replaying the detection's headers/cookies plus a browser User-Agent.
async fn ffmpeg_frame_from_url(url: &str, ctx: &RequestContext) -> Option<Vec<u8>> {
    let mut header_blob = String::new();
    let mut have_ua = false;
    for (k, v) in &ctx.headers {
        let lk = k.to_ascii_lowercase();
        if matches!(lk.as_str(), "host" | "accept-encoding" | "connection" | "content-length") {
            continue;
        }
        if lk == "user-agent" {
            have_ua = true;
        }
        header_blob.push_str(k);
        header_blob.push_str(": ");
        header_blob.push_str(v);
        header_blob.push_str("\r\n");
    }
    if let Some(cookie) = &ctx.cookie {
        header_blob.push_str("Cookie: ");
        header_blob.push_str(cookie);
        header_blob.push_str("\r\n");
    }

    // For a playlist (HLS/DASH) seeking means fetching every segment up to the
    // offset, so take frame 0 in a single attempt. For a plain media URL, one
    // seeked attempt (nicer frame) then an unseeked fallback.
    let is_playlist = url_ends_with(url, "m3u8") || url_ends_with(url, "mpd");
    let seeks: &[&str] = if is_playlist { &["0"] } else { &["1", "0"] };

    for seek in seeks {
        let mut cmd = tokio::process::Command::new("ffmpeg");
        cmd.kill_on_drop(true);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-rw_timeout", "10000000"]);
        if is_playlist {
            cmd.args(["-probesize", "800000", "-analyzeduration", "2000000"]);
        }
        if !have_ua {
            cmd.args(["-user_agent", FALLBACK_UA]);
        }
        if !header_blob.is_empty() {
            cmd.args(["-headers", &header_blob]);
        }
        cmd.args([
            "-ss", seek,
            "-i", url,
            "-frames:v", "1",
            "-vf", "scale='min(400,iw)':-2",
            "-f", "image2",
            "-vcodec", "mjpeg",
            "-q:v", "4",
            "pipe:1",
        ]);
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let Ok(child) = cmd.spawn() else { return None };
        let out = match tokio::time::timeout(FFMPEG_TIMEOUT, child.wait_with_output()).await {
            Ok(Ok(out)) => out,
            _ => continue,
        };
        if out.status.success() && !out.stdout.is_empty() && out.stdout.len() <= MAX_FRAME_BYTES {
            return Some(out.stdout);
        }
    }
    None
}

/// Minimal [`DownloadReq`] for a probe-only call (no dest, no progress).
fn probe_req(
    url: String,
    ctx: RequestContext,
    config: luedd_core::backend::BackendConfig,
) -> luedd_core::backend::DownloadReq {
    luedd_core::backend::DownloadReq {
        url,
        dest_dir: std::path::PathBuf::from("."),
        filename_hint: None,
        ctx,
        quality: None,
        extras: Default::default(),
        concurrency: 1,
        config,
    }
}

async fn set_monitoring(State(state): State<Arc<AppState>>, body: Bytes) -> Json<SyncResponse> {
    #[derive(Deserialize)]
    struct Req {
        enabled: bool,
    }
    if let Ok(req) = serde_json::from_slice::<Req>(&body) {
        MONITORING.store(req.enabled, Ordering::Relaxed);
        tracing::info!(enabled = req.enabled, "browser monitoring toggled from the detection window");
    }
    Json(default_sync_response(video_list(&state).await))
}

async fn clear(State(state): State<Arc<AppState>>, _body: Bytes) -> Json<SyncResponse> {
    state.detected.lock().await.clear();
    state.preview_cache.lock().await.clear();
    state.page_thumbs.lock().await.clear();
    state.quality_cache.lock().await.clear();
    Json(default_sync_response(video_list(&state).await))
}

#[allow(clippy::too_many_arguments)]
async fn queue_url(
    state: &AppState,
    url: String,
    filename_hint: Option<String>,
    title_hint: Option<String>,
    headers: HashMap<String, String>,
    cookie: Option<String>,
    quality: Option<String>,
    extras: std::collections::BTreeMap<String, String>,
    preview: Option<(String, String)>,
    // Force the plugin-view grouping key instead of letting the backend resolve
    // it (the profile-archive walker already knows the `@account`).
    author_hint: Option<String>,
    // Put the file in `<download_dir>/<dir_hint>/` (a shared per-profile folder,
    // instaloader-style) instead of the backend's per-item folder. Deleting one
    // such entry only removes its own file(s), never the shared folder.
    dir_hint: Option<String>,
    // Don't start the transfer inline. Add it as `Queued` and let the caller
    // kick `run_queued` so the concurrency semaphore actually caps parallelism
    // (bulk profile archives would otherwise fire ~24 transfers per page at
    // once and choke the app).
    defer: bool,
) -> Option<String> {
    // Dedup: if this exact URL already has an in-flight entry, hand back its id
    // instead of queuing a second one. A double-click (or a viewer firing the
    // same "Download story" twice) would otherwise spawn parallel runs fighting
    // over the same output folder, leaving one stuck `Downloading`. Finished
    // entries are NOT deduped — a `stories/<user>/` URL is re-used every day.
    {
        use luedd_core::queue::DownloadStatus as S;
        let want = url.trim_end_matches('/');
        if let Some(e) = state.store.list_entries().await.into_iter().find(|e| {
            e.url.trim_end_matches('/') == want
                && matches!(e.status, S::Queued | S::Downloading | S::Converting | S::Paused)
        }) {
            return Some(e.id);
        }
    }

    let ctx = RequestContext { headers: headers.clone(), cookie: cookie.clone() };

    let settings = state.config.settings.get().await;
    let backend = state.registry.resolve(&url, &ctx, &settings.backends).await;
    let backend_id = backend.id().to_string();
    let kind = luedd_core::backend::kind_for_backend_id(&backend_id);

    // Instagram's API now demands a logged-in session even for public posts. If
    // the detection carried no (or a logged-out) cookie, use the session the
    // extension pushed to the pool.
    let cookie = if backend_id == "instagram" && cookie.as_deref().and_then(sessionid_of).is_none() {
        state.ig_cookie(None).await.or(cookie)
    } else {
        cookie
    };
    let ctx = RequestContext { headers: headers.clone(), cookie: cookie.clone() };

    // A post / reel URL carries only a shortcode (`/p/<code>`), so by default it
    // lands in a folder named after that code. Resolve the owner (one cached
    // request) and file it under the account instead, like the profile archive.
    let (author_hint, dir_hint) = if backend_id == "instagram" && author_hint.is_none() && dir_hint.is_none() {
        match state.instagram.resolve_account(&url, cookie.as_deref(), &settings.backends.instagram).await {
            Some(owner) => {
                let owner = owner.trim_start_matches('@').to_string();
                (Some(format!("@{owner}")), Some(owner))
            }
            None => (None, None),
        }
    } else {
        (author_hint, dir_hint)
    };

    // Only the plain-HTTP backend needs a network round-trip to sniff the real
    // file extension. A plugin backend (Instagram, yt-dlp — all of which map to
    // the Http *kind*) names its own outputs, so skip the sniff: it was adding
    // 1-2 s to every viewer "download" click.
    let detected_ext = if backend_id == "http"
        && matches!(DownloadKind::guess_from_url(&url), DownloadKind::Http)
    {
        luedd_core::naming::resolve_real_extension(&state.manager.http_client(), &url, &ctx).await
    } else {
        None
    };

    let filename = filename_hint.filter(|f| !f.is_empty()).unwrap_or_else(|| {
        luedd_core::naming::suggest_filename(title_hint.as_deref(), &url, detected_ext.as_deref())
    });
    // A shared per-profile folder wins over the default flat layout.
    let shared_dir = dir_hint.as_deref().filter(|s| !s.is_empty()).map(|d| {
        let safe: String = d
            .trim_start_matches('@')
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' { c } else { '_' })
            .collect();
        settings.download_dir.join(safe)
    });
    let dest = match &shared_dir {
        Some(dir) => dir.join(&filename),
        None => luedd_core::naming::dest_path(&settings.download_dir, &url, &filename),
    };
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await.ok();
    }
    let dest = luedd_core::jobs::sanitize_dest_for_kind(&dest, kind);

    // Cheap pre-run grouping metadata for the per-plugin views.
    let meta = {
        let req = luedd_core::backend::DownloadReq {
            url: url.clone(),
            dest_dir: dest.parent().map(std::path::PathBuf::from).unwrap_or_default(),
            filename_hint: dest.file_name().map(|s| s.to_string_lossy().into_owned()),
            ctx: ctx.clone(),
            quality: quality.clone(),
            extras: extras.clone(),
            concurrency: 1,
            config: settings.backends.clone(),
        };
        backend.describe(&req).await
    };

    // A backend that wants its own output folder (Instagram): re-root the dest
    // into it and remember it on the entry so a delete removes the whole folder.
    // Skipped when the caller pinned a shared per-profile folder.
    let dest = match (&shared_dir, &meta.out_dir) {
        (None, Some(dir)) => {
            tokio::fs::create_dir_all(dir).await.ok();
            match dest.file_name() {
                Some(name) => dir.join(name),
                None => dest,
            }
        }
        _ => dest,
    };

    tracing::info!(%url, dest = %dest.display(), backend = %backend_id, "queued download from browser extension");
    let mut entry = DownloadEntry::new(url, dest, kind)
        .with_backend_id(backend_id)
        .with_request_context(headers, cookie)
        .with_quality(quality)
        .with_extras(extras)
        .with_preview(preview);
    entry.author = author_hint.or(meta.author);
    entry.title = meta.title.or(title_hint);
    entry.media_class = meta.media_class;
    // A shared folder must NOT be wiped when one entry in it is deleted.
    entry.out_dir = if shared_dir.is_some() { None } else { meta.out_dir };
    let id = entry.id.clone();
    if let Err(e) = state.store.add_entry(entry).await {
        tracing::warn!(error = %e, "failed to persist download entry from extension");
        return None;
    }

    if defer {
        // Left as `Queued`. The caller kicks `run_queued` once it has queued
        // the whole batch, so the concurrency semaphore caps parallelism.
        return Some(id);
    }
    let manager = state.manager.clone();
    let spawn_id = id.clone();
    tokio::spawn(async move {
        if let Err(e) = manager.run_entry_now(&spawn_id).await {
            tracing::warn!(error = %e, id = %spawn_id, "immediate run of queued download failed to start");
        }
    });
    Some(id)
}

// ------------------------------------------------------------------------
// Luedd-JSON: scan a JSON document for asset URLs, then queue the chosen ones

/// Lowercase host of an absolute URL.
fn host_part(url: &str) -> Option<String> {
    let after = url.split_once("://")?.1;
    let authority = after.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.split(':').next()?.to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// Last two labels of a host (`cdn.site.com` -> `site.com`). Good enough to
/// pair a site's cookie with its CDN subdomains.
fn registrable(host: &str) -> String {
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        host.to_string()
    } else {
        labels[labels.len() - 2..].join(".")
    }
}

#[derive(Debug, Deserialize)]
struct JsonScanReq {
    #[serde(default)]
    url: Option<String>,
    /// Raw JSON text (pasted or read from a dropped file) instead of a URL.
    #[serde(default)]
    text: Option<String>,
    #[serde(default, rename = "scanAll")]
    scan_all: bool,
    #[serde(default, rename = "nameKey")]
    name_key: Option<String>,
    #[serde(default)]
    cookie: Option<String>,
    /// File name when the text came from a local file (names the library entry).
    #[serde(default)]
    name: Option<String>,
}

fn json_err(kind: &str, msg: impl std::fmt::Display, cookie_used: bool) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "ok": false, "kind": kind, "error": msg.to_string(), "cookie_used": cookie_used }))
}

async fn json_scan(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<JsonScanReq>(&body) else {
        return json_err("request", "malformed request", false);
    };
    let mut cookie_used = false;
    let mut source = String::new();
    let mut source_key = String::new();
    let (text, base) = if let Some(text) = req.text.as_deref().filter(|t| !t.trim().is_empty()) {
        (text.to_string(), None)
    } else if let Some(url) = req.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return json_err("request", "not an http(s) URL", false);
        }
        source = url.to_string();
        let cookie = match req.cookie.clone().filter(|c| !c.trim().is_empty()) {
            Some(c) => {
                state.remember_host_cookie(url, &c).await;
                Some(c)
            }
            None => state.cookie_for_url(url).await,
        };
        cookie_used = cookie.is_some();
        let mut headers = HashMap::new();
        headers.insert("Accept".to_string(), "application/json, text/plain, */*".to_string());
        if let Some(host) = host_part(url) {
            headers.insert("Referer".to_string(), format!("https://{host}/"));
        }
        let ctx = RequestContext { headers, cookie };
        match state.manager.http_client().get_text(url, &ctx.to_options(None)).await {
            Ok(t) => (t, url::Url::parse(url).ok()),
            Err(e) => return json_err("fetch", e, cookie_used),
        }
    } else {
        return json_err("request", "give a URL or JSON text", false);
    };

    let bytes = text.len();
    if let Some(n) = req.name.as_deref().filter(|n| !n.is_empty()) {
        source_key = format!("file:{n}");
    } else if !source.is_empty() {
        source_key = source.clone();
    }
    let opts = luedd_core::json_assets::ScanOptions {
        base,
        scan_all: req.scan_all,
        name_key: req.name_key.filter(|k| !k.trim().is_empty()),
    };
    let scanned = tokio::task::spawn_blocking(move || {
        let t = text.trim_start_matches('\u{feff}');
        match serde_json::from_str::<serde_json::Value>(t) {
            Ok(v) => Ok(luedd_core::json_assets::scan(&v, &opts)),
            Err(e) => Err((t.trim_start().starts_with('<'), e.to_string())),
        }
    })
    .await;
    match scanned {
        Ok(Ok(res)) => {
            if !source_key.is_empty() {
                let _ = state.json_library.scanned(&source_key, res.assets.len() as u32).await;
            }
            let mut counts = serde_json::json!({ "image": 0, "video": 0, "audio": 0, "other": 0 });
            for a in &res.assets {
                let k = match a.class {
                    luedd_core::json_assets::AssetClass::Image => "image",
                    luedd_core::json_assets::AssetClass::Video => "video",
                    luedd_core::json_assets::AssetClass::Audio => "audio",
                    luedd_core::json_assets::AssetClass::Other => "other",
                };
                counts[k] = (counts[k].as_u64().unwrap_or(0) + 1).into();
            }
            Json(serde_json::json!({
                "ok": true, "source": source, "bytes": bytes, "cookie_used": cookie_used,
                "nodes": res.nodes, "truncated": res.truncated, "counts": counts, "assets": res.assets,
            }))
        }
        Ok(Err((html, msg))) => {
            if html {
                json_err("html", "the server answered with HTML, not JSON (login page?)", cookie_used)
            } else {
                json_err("parse", msg, cookie_used)
            }
        }
        Err(e) => json_err("parse", e, cookie_used),
    }
}

#[derive(Debug, Deserialize)]
struct JsonOpenReq {
    url: String,
    #[serde(default)]
    cookie: Option<String>,
}

/// The extension's "Review in Lüdd": remember the session, park the URL for the
/// main window and ask it to come forward.
async fn json_open(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<JsonOpenReq>(&body) else {
        return Json(serde_json::json!({ "ok": false }));
    };
    if let Some(c) = &req.cookie {
        state.remember_host_cookie(&req.url, c).await;
    }
    let _ = state.json_library.record(&req.url).await;
    *state.pending_json.lock().await = Some(req.url.clone());
    if let Some(tx) = &state.config.on_json_open {
        let _ = tx.send(req.url);
    } else if let Some(tx) = &state.config.on_focus_request {
        let _ = tx.send(());
    }
    Json(serde_json::json!({ "ok": true }))
}

async fn json_library_list(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "sources": state.json_library.snapshot().await.sources }))
}

#[derive(Debug, Deserialize)]
struct JsonUrlReq {
    url: String,
    #[serde(default)]
    cookie: Option<String>,
}

/// The extension saw a JSON document on a page: remember it (and its session).
async fn json_catch(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<JsonUrlReq>(&body) else {
        return Json(serde_json::json!({ "ok": false }));
    };
    if let Some(c) = &req.cookie {
        state.remember_host_cookie(&req.url, c).await;
    }
    let ok = state.json_library.record(&req.url).await.is_ok();
    Json(serde_json::json!({ "ok": ok }))
}

async fn json_forget(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<JsonUrlReq>(&body) else {
        return Json(serde_json::json!({ "ok": false }));
    };
    let ok = state.json_library.forget(&req.url).await.unwrap_or(false);
    Json(serde_json::json!({ "ok": ok }))
}

/// Taken once by the main window's poll.
async fn json_pending(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let url = state.pending_json.lock().await.take();
    Json(serde_json::json!({ "url": url }))
}

#[derive(Debug, Deserialize)]
struct JsonQueueAsset {
    url: String,
    #[serde(default)]
    name: String,
    /// Sub-folder inside the root, `/`-separated (empty = directly in root).
    #[serde(default)]
    folder: String,
    /// `image | video | audio | other`: sub-group in the plugin view.
    #[serde(default)]
    class: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JsonQueueReq {
    assets: Vec<JsonQueueAsset>,
    /// Folder under the download dir that holds the whole batch.
    #[serde(default)]
    root: String,
    /// The JSON's own URL: its session cookie and origin are reused for assets.
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    cookie: Option<String>,
}

/// One path component made safe for every OS (no separators, no leading dots).
fn safe_segment(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    trimmed.chars().take(80).collect::<String>().trim().to_string()
}

async fn json_queue(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<JsonQueueReq>(&body) else {
        return Json(serde_json::json!({ "queued": 0, "skipped": 0, "error": "malformed request" }));
    };
    let settings = state.config.settings.get().await;
    let mut root = settings.download_dir.clone();
    let root_name = safe_segment(&req.root);
    if !root_name.is_empty() {
        root.push(root_name);
    }
    let source_cookie = match req.cookie.clone().filter(|c| !c.trim().is_empty()) {
        Some(c) => Some(c),
        None => match &req.source {
            Some(s) => state.cookie_for_url(s).await,
            None => None,
        },
    };
    let source_reg = req.source.as_deref().and_then(host_part).map(|h| registrable(&h));
    let referer = req.source.as_deref().and_then(host_part).map(|h| format!("https://{h}/"));

    // already queued / running: don't double up a re-submitted batch
    let busy: std::collections::HashSet<String> = {
        use luedd_core::queue::DownloadStatus as S;
        state
            .store
            .list_entries()
            .await
            .into_iter()
            .filter(|e| matches!(e.status, S::Queued | S::Downloading | S::Converting | S::Paused))
            .map(|e| e.url)
            .collect()
    };

    let group = format!("json-{}", unix_now());
    // plugin-view group header: the JSON's own name (`gallery`), else the folder
    let label = match req.source.as_deref() {
        Some(s) if !s.is_empty() => luedd_core::json_library::name_and_host(s).0,
        _ => if req.root.trim().is_empty() { "JSON".to_string() } else { req.root.trim().to_string() },
    };
    let mut used: std::collections::HashSet<std::path::PathBuf> = std::collections::HashSet::new();
    let mut made_dirs: std::collections::HashSet<std::path::PathBuf> = std::collections::HashSet::new();
    let mut host_cookie: HashMap<String, Option<String>> = HashMap::new();
    let mut entries = Vec::with_capacity(req.assets.len());
    let mut skipped = 0usize;
    for (i, a) in req.assets.iter().enumerate() {
        if !(a.url.starts_with("http://") || a.url.starts_with("https://")) || busy.contains(&a.url) {
            skipped += 1;
            continue;
        }
        let mut dir = root.clone();
        for seg in a.folder.split('/').map(safe_segment).filter(|s| !s.is_empty()) {
            dir.push(seg);
        }
        let mut name = safe_segment(&a.name);
        if name.is_empty() {
            name = format!("asset_{}", i + 1);
        }
        // two assets with the same file name in one folder: `name_2.ext`
        let mut dest = dir.join(&name);
        let mut n = 2;
        while !used.insert(dest.clone()) {
            let p = std::path::Path::new(&name);
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(&name);
            let candidate = match p.extension().and_then(|e| e.to_str()) {
                Some(ext) => format!("{stem}_{n}.{ext}"),
                None => format!("{stem}_{n}"),
            };
            dest = dir.join(candidate);
            n += 1;
        }
        if made_dirs.insert(dir.clone()) {
            tokio::fs::create_dir_all(&dir).await.ok();
        }

        let host = host_part(&a.url).unwrap_or_default();
        let cookie = match host_cookie.get(&host) {
            Some(c) => c.clone(),
            None => {
                let mut c = state.cookie_for_url(&a.url).await;
                if c.is_none() && source_reg.as_deref() == Some(registrable(&host).as_str()) {
                    c = source_cookie.clone();
                }
                host_cookie.insert(host, c.clone());
                c
            }
        };
        let mut headers = HashMap::new();
        if let Some(r) = &referer {
            headers.insert("Referer".to_string(), r.clone());
        }
        // the Lüdd-JSON backend runs the entry; the transport (http/hls/dash) is
        // still picked from the URL, which also fixes the file extension
        let transport = state.registry.quick_id(&a.url, &settings.backends);
        let kind = luedd_core::backend::kind_for_backend_id(transport);
        let dest = luedd_core::jobs::sanitize_dest_for_kind(&dest, kind);
        let mut entry = DownloadEntry::new(a.url.clone(), dest, kind)
            .with_backend_id("json")
            .with_request_context(headers, cookie);
        entry.author = Some(label.clone());
        entry.title = std::path::Path::new(&name).file_name().map(|n| n.to_string_lossy().into_owned());
        entry.media_class = a.class.clone().filter(|c| !c.is_empty());
        entry.extras.insert("luedd_json".to_string(), group.clone());
        entries.push(entry);
    }
    let queued = entries.len();
    if queued > 0 {
        if let Err(e) = state.store.add_entries(entries).await {
            tracing::warn!(error = %e, "failed to persist Luedd-JSON batch");
            return Json(serde_json::json!({ "queued": 0, "skipped": skipped, "error": e.to_string() }));
        }
        let mgr = state.manager.clone();
        tokio::spawn(async move {
            let _ = mgr.run_queued().await;
        });
    }
    if let Some(s) = req.source.as_deref().filter(|s| !s.is_empty()) {
        let _ = state.json_library.add_queued(s, queued as u32).await;
    }
    tracing::info!(queued, skipped, root = %root.display(), "Luedd-JSON batch queued");
    Json(serde_json::json!({ "queued": queued, "skipped": skipped, "dir": root.to_string_lossy(), "group": group }))
}

// ---- Lüdd-Docs: documents captured page by page in the browser ------------

/// Pages of one in-progress capture, kept on disk until `/docs/finish`.
struct DocSession {
    dir: std::path::PathBuf,
    site: String,
    title: String,
    url: String,
    pages: std::collections::BTreeMap<u32, std::path::PathBuf>,
    started: i64,
}

#[derive(Deserialize)]
struct DocsBeginReq {
    #[serde(default)]
    site: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
}

#[derive(Deserialize)]
struct DocsPageReq {
    id: String,
    n: u32,
    /// base64, with or without a `data:...;base64,` prefix
    data: String,
}

#[derive(Deserialize)]
struct DocsIdReq {
    id: String,
}

#[derive(Deserialize)]
struct DocsFileReq {
    #[serde(default)]
    site: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    data: String,
}

fn decode_b64_payload(s: &str) -> Option<Vec<u8>> {
    let raw = s.split_once("base64,").map(|(_, b)| b).unwrap_or(s);
    base64::engine::general_purpose::STANDARD.decode(raw.trim()).ok()
}

fn docs_err(msg: impl std::fmt::Display) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "ok": false, "error": msg.to_string() }))
}

async fn docs_begin(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<DocsBeginReq>(&body) else {
        return docs_err("malformed request");
    };
    let id = format!("{:x}{:x}", unix_now(), state.next_doc_id.fetch_add(1, Ordering::Relaxed));
    let dir = std::env::temp_dir().join("luedd-docs").join(&id);
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        return docs_err(e);
    }
    let mut sessions = state.docs.lock().await;
    // drop abandoned captures (tab closed mid-way) after a day
    let now = unix_now();
    let stale: Vec<String> = sessions.iter().filter(|(_, s)| now - s.started > 86_400).map(|(k, _)| k.clone()).collect();
    for k in stale {
        if let Some(s) = sessions.remove(&k) {
            let _ = tokio::fs::remove_dir_all(&s.dir).await;
        }
    }
    sessions.insert(
        id.clone(),
        DocSession { dir, site: req.site, title: req.title, url: req.url, pages: Default::default(), started: now },
    );
    Json(serde_json::json!({ "ok": true, "id": id }))
}

async fn docs_page(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<DocsPageReq>(&body) else {
        return docs_err("malformed request");
    };
    let Some(bytes) = decode_b64_payload(&req.data) else {
        return docs_err("bad page data");
    };
    let path = {
        let sessions = state.docs.lock().await;
        let Some(s) = sessions.get(&req.id) else {
            return docs_err("unknown capture");
        };
        s.dir.join(format!("{:06}.jpg", req.n))
    };
    if let Err(e) = tokio::fs::write(&path, &bytes).await {
        return docs_err(e);
    }
    let mut sessions = state.docs.lock().await;
    let Some(s) = sessions.get_mut(&req.id) else {
        return docs_err("unknown capture");
    };
    s.pages.insert(req.n, path);
    Json(serde_json::json!({ "ok": true, "count": s.pages.len() }))
}

async fn docs_abort(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    if let Ok(req) = serde_json::from_slice::<DocsIdReq>(&body) {
        if let Some(s) = state.docs.lock().await.remove(&req.id) {
            let _ = tokio::fs::remove_dir_all(&s.dir).await;
        }
    }
    Json(serde_json::json!({ "ok": true }))
}

/// Write `bytes` to `<download_dir>/<site>/<title>.pdf` and record it as a
/// finished Lüdd-Docs entry.
async fn save_doc(
    state: &Arc<AppState>,
    site: &str,
    title: &str,
    url: &str,
    bytes: Vec<u8>,
    pages: usize,
) -> Json<serde_json::Value> {
    let settings = state.config.settings.get().await;
    let site_name = {
        let s = safe_segment(site);
        if s.is_empty() { "Documents".to_string() } else { s }
    };
    let dir = settings.download_dir.join(&site_name);
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        return docs_err(e);
    }
    let mut stem = safe_segment(title);
    if stem.is_empty() {
        stem = format!("document_{}", unix_now());
    }
    let mut dest = dir.join(format!("{stem}.pdf"));
    let mut n = 2;
    while tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        dest = dir.join(format!("{stem}_{n}.pdf"));
        n += 1;
    }
    if let Err(e) = tokio::fs::write(&dest, &bytes).await {
        return docs_err(e);
    }
    let mut entry = DownloadEntry::new(url.to_string(), dest.clone(), DownloadKind::Http).with_backend_id("docs");
    entry.status = luedd_core::queue::DownloadStatus::Finished;
    entry.author = Some(if site.trim().is_empty() { "Documents".to_string() } else { site.trim().to_string() });
    entry.title = Some(if title.trim().is_empty() { stem.clone() } else { title.trim().to_string() });
    entry.media_class = Some("document".to_string());
    entry.expected_files = None;
    if let Err(e) = state.store.add_entry(entry).await {
        tracing::warn!(error = %e, "failed to record Luedd-Docs entry");
    }
    tracing::info!(pages, path = %dest.display(), "Luedd-Docs document saved");
    Json(serde_json::json!({ "ok": true, "path": dest.to_string_lossy(), "pages": pages }))
}

async fn docs_finish(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<DocsIdReq>(&body) else {
        return docs_err("malformed request");
    };
    let Some(s) = state.docs.lock().await.remove(&req.id) else {
        return docs_err("unknown capture");
    };
    let mut jpegs = Vec::with_capacity(s.pages.len());
    for path in s.pages.values() {
        match tokio::fs::read(path).await {
            Ok(b) => jpegs.push(b),
            Err(e) => {
                let _ = tokio::fs::remove_dir_all(&s.dir).await;
                return docs_err(e);
            }
        }
    }
    let _ = tokio::fs::remove_dir_all(&s.dir).await;
    if jpegs.is_empty() {
        return docs_err("no pages captured");
    }
    let pdf = match luedd_core::docs_pdf::jpegs_to_pdf(&jpegs, &s.title) {
        Ok(p) => p,
        Err(e) => return docs_err(e),
    };
    save_doc(&state, &s.site, &s.title, &s.url, pdf, jpegs.len()).await
}

/// A ready-made PDF (Chrome print-to-PDF: selectable text).
async fn docs_file(State(state): State<Arc<AppState>>, body: Bytes) -> Json<serde_json::Value> {
    let Ok(req) = serde_json::from_slice::<DocsFileReq>(&body) else {
        return docs_err("malformed request");
    };
    let Some(bytes) = decode_b64_payload(&req.data) else {
        return docs_err("bad pdf data");
    };
    if !bytes.starts_with(b"%PDF") {
        return docs_err("not a PDF");
    }
    save_doc(&state, &req.site, &req.title, &req.url, bytes, 0).await
}

fn flatten_headers(headers: HashMap<String, Vec<String>>, user_agent: Option<String>) -> HashMap<String, String> {
    let mut flat: HashMap<String, String> = headers.into_iter().map(|(k, v)| (k, v.join(", "))).collect();
    if let Some(ua) = user_agent {
        flat.retain(|k, _| !k.eq_ignore_ascii_case("user-agent"));
        flat.insert("User-Agent".to_string(), ua);
    }
    flat
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatten_headers_prefers_captured_user_agent_over_request_headers_capture() {
        let mut headers = HashMap::new();
        headers.insert("Referer".to_string(), vec!["https://page.example/".to_string()]);
        headers.insert("user-agent".to_string(), vec!["stale-from-webrequest".to_string()]);

        let flat = flatten_headers(headers, Some("real-navigator-user-agent".to_string()));

        let uas: Vec<_> = flat.iter().filter(|(k, _)| k.eq_ignore_ascii_case("user-agent")).collect();
        assert_eq!(uas.len(), 1, "must not keep both a webRequest-captured and a navigator-supplied User-Agent");
        assert_eq!(flat.get("User-Agent").unwrap(), "real-navigator-user-agent");
        assert_eq!(flat.get("Referer").unwrap(), "https://page.example/");
    }

    #[test]
    fn video_list_item_shows_a_filename_not_the_raw_link_in_info() {
        let item = to_video_list_item(
            "v1",
            "https://cdn.example/abc123.mp4?token=secret",
            None,
            Some("My Cool Video"),
            Some("https://site.example/watch?v=1"),
            false,
            false,
            "Lüdd",
            None,
        );
        assert_eq!(item.info, "My Cool Video.mp4");
        assert_eq!(item.url, "https://cdn.example/abc123.mp4?token=secret");
        assert_eq!(item.page_url.as_deref(), Some("https://site.example/watch?v=1"));
    }

    #[test]
    fn video_list_item_falls_back_to_url_derived_name_without_a_title() {
        let item =
            to_video_list_item("v1", "https://cdn.example/movie.mkv", None, None, None, false, false, "Lüdd", None);
        assert_eq!(item.info, "movie.mkv");
        assert_eq!(item.page_url, None);
    }

    #[test]
    fn kind_from_content_type_recognises_extensionless_streams() {
        assert_eq!(kind_from_content_type(Some("application/vnd.apple.mpegurl")), Some("hls"));
        assert_eq!(kind_from_content_type(Some("application/x-mpegURL; charset=utf-8")), Some("hls"));
        assert_eq!(kind_from_content_type(Some("application/dash+xml")), Some("dash"));
        assert_eq!(kind_from_content_type(Some("video/mp4")), Some("video"));
        assert_eq!(kind_from_content_type(Some("audio/mpeg")), Some("audio"));
        assert_eq!(kind_from_content_type(Some("image/webp")), Some("image"));
        assert_eq!(kind_from_content_type(Some("text/html")), None);
        assert_eq!(kind_from_content_type(None), None);
    }

    #[test]
    fn looks_like_image_uses_content_type_then_url_extension() {
        assert!(looks_like_image(Some("image/jpeg"), "https://cdn.example/x"));
        assert!(looks_like_image(Some("IMAGE/PNG; charset=binary"), "https://cdn.example/x"));
        assert!(looks_like_image(None, "https://cdn.example/photo.WEBP?v=2"));
        assert!(!looks_like_image(Some("video/mp4"), "https://cdn.example/clip.mp4"));
        assert!(!looks_like_image(None, "https://cdn.example/stream.m3u8"));
    }

    #[test]
    fn default_media_exts_cover_hls_and_dash_manifests() {
        assert!(DEFAULT_MEDIA_EXTS.contains(&".M3U8"));
        assert!(DEFAULT_MEDIA_EXTS.contains(&".MPD"));
    }

    #[test]
    fn default_media_exts_and_types_cover_documents_and_images() {
        assert!(DEFAULT_MEDIA_EXTS.contains(&".PDF"));
        assert!(DEFAULT_MEDIA_EXTS.contains(&".JPG"));
        assert!(DEFAULT_MEDIA_EXTS.contains(&".PNG"));
        assert!(DEFAULT_MEDIA_TYPES.contains(&"application/pdf"));
        assert!(DEFAULT_MEDIA_TYPES.contains(&"image/"));
    }

    #[test]
    fn yt_caught_of_gives_deterministic_thumbnail_for_youtube_only() {
        let thumb = |u: &str| yt_caught_of(u, None).and_then(|(_, c)| c.thumbnail);
        let want = Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg".to_string());
        assert_eq!(thumb("https://www.youtube.com/watch?v=dQw4w9WgXcQ"), want);
        assert_eq!(thumb("https://youtu.be/dQw4w9WgXcQ"), want);
        assert_eq!(thumb("https://www.youtube.com/shorts/dQw4w9WgXcQ"), want);
        assert_eq!(thumb("https://vimeo.com/123456789"), None);
    }

    #[test]
    fn yt_caught_of_only_matches_watchable_urls() {
        let id = |u: &str| yt_caught_of(u, None).map(|(_, c)| c.id);

        // watchable
        assert_eq!(id("https://www.youtube.com/watch?v=dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(id("https://youtu.be/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(id("https://www.youtube.com/shorts/abcdefg").as_deref(), Some("abcdefg"));
        assert_eq!(id("https://www.twitch.tv/videos/123456789").as_deref(), Some("v123456789"));
        assert_eq!(id("https://x.com/someone/status/1790000000000000000").as_deref(), Some("1790000000000000000"));
        assert_eq!(id("https://vimeo.com/76979871").as_deref(), Some("76979871"));

        // NOT watchable
        assert!(yt_caught_of("https://www.youtube.com/feed/subscriptions", None).is_none());
        assert!(yt_caught_of("https://www.youtube.com/", None).is_none());
        assert!(yt_caught_of("https://www.youtube.com/results?search_query=cats", None).is_none());
        assert!(yt_caught_of("https://www.youtube.com/@SomeChannel", None).is_none());
        assert!(yt_caught_of("https://x.com/someone", None).is_none());
        assert!(yt_caught_of("https://www.twitch.tv/someone", None).is_none());
    }

    #[test]
    fn yt_caught_of_canonicalises_youtube_playlist_variants() {
        let u = |s: &str| yt_caught_of(s, None).map(|(_, c)| c.url);
        let want = Some("https://www.youtube.com/watch?v=CUtNDBBLFpI".to_string());
        assert_eq!(u("https://www.youtube.com/watch?v=CUtNDBBLFpI&list=RDx&index=2"), want);
        assert_eq!(u("https://www.youtube.com/watch?v=CUtNDBBLFpI&list=RDx&index=3"), want);
        assert_eq!(u("https://youtu.be/CUtNDBBLFpI?si=abcd"), want);
        assert_eq!(
            u("https://www.youtube.com/shorts/abcdefg?feature=share"),
            Some("https://www.youtube.com/shorts/abcdefg".to_string())
        );
    }
}
