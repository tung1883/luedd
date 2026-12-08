//! Pluggable download backends.
//!
//! Every download runs through a [`DownloadBackend`]. The three built-ins
//! (`http`, `hls`, `dash`) wrap the existing [`crate::jobs`] engine unchanged;
//! new sites/protocols (yt-dlp, Instagram, BitTorrent, …) are added by
//! implementing the trait and calling [`BackendRegistry::register`].

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use luedd_media::quality::QualityOption;
use luedd_net::{HttpClient, ProgressTx, RequestContext};

use crate::jobs::DownloadKind;

pub mod builtin;
pub mod instagram;
pub mod instaloader;
pub mod docs;
pub mod json;
#[cfg(feature = "torrent")]
pub mod torrent;
pub mod ytdlp;

pub use builtin::{DashBackend, HlsBackend, HttpBackend};
pub use instagram::InstagramBackend;
pub use docs::DocsBackend;
pub use json::JsonBackend;
#[cfg(feature = "torrent")]
pub use torrent::{
    TorrentBackend, TorrentDetail, TorrentFileStat, TorrentPeer, TorrentPreview, TorrentPreviewFile,
    TorrentStat,
};
pub use ytdlp::YtdlpBackend;

/// How strongly a backend claims a URL. Higher wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    No,
    Weak,
    Strong,
    Certain,
}

/// A content-type / extension sniff, offered to `can_handle` for a second
/// opinion when the URL alone is ambiguous.
#[derive(Debug, Clone, Default)]
pub struct Sniff {
    pub real_ext: Option<String>,
    pub content_type: Option<String>,
}

/// Everything a backend needs to run one download.
#[derive(Clone)]
pub struct DownloadReq {
    pub url: String,
    /// Directory the output goes in; the backend picks the final file name(s).
    pub dest_dir: PathBuf,
    pub filename_hint: Option<String>,
    pub ctx: RequestContext,
    /// Opaque, backend-defined variant key (from `probe_qualities`).
    pub quality: Option<String>,
    /// Backend-defined per-download flags (yt-dlp: `subs` / `thumbnail` /
    /// `chapters`). Empty for most downloads; other backends ignore it.
    pub extras: std::collections::BTreeMap<String, String>,
    pub concurrency: usize,
    pub config: BackendConfig,
}

/// What a completed download produced. Plural for torrents / IG carousels.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub files: Vec<PathBuf>,
    /// Grouping metadata for the per-plugin views, discovered during the run
    /// (yt-dlp channel, Instagram account…). Written onto the entry on success.
    pub meta: EntryMeta,
    /// How many media items this download *should* have produced (an Instagram
    /// carousel's item count). `files.len() < expected_units` => a partial
    /// success — some items failed but not all. `None` = not applicable.
    pub expected_units: Option<u64>,
}

impl Outcome {
    pub fn single(path: PathBuf) -> Self {
        Self { files: vec![path], meta: EntryMeta::default(), expected_units: None }
    }
}

/// Optional grouping fields the plugin views key off. Every field independently
/// optional so a backend fills only what it knows.
#[derive(Debug, Clone, Default)]
pub struct EntryMeta {
    /// yt-dlp channel/uploader, or an Instagram `@account`.
    pub author: Option<String>,
    /// A human title (yt-dlp video title).
    pub title: Option<String>,
    /// Instagram sub-group: `post | reel | profile | story | highlight`.
    pub media_class: Option<String>,
    /// A dedicated folder this entry's output lives in (Instagram writes a whole
    /// carousel / profile / story here). Set at `describe` time so deleting the
    /// entry can remove the folder wholesale - partial downloads included.
    pub out_dir: Option<PathBuf>,
}

impl EntryMeta {
    pub fn is_empty(&self) -> bool {
        self.author.is_none()
            && self.title.is_none()
            && self.media_class.is_none()
            && self.out_dir.is_none()
    }
}

/// Why a quality probe failed, worded for the browser's quality menu.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProbeFailure {
    pub title: &'static str,
    pub message: &'static str,
    /// What the menu offers besides retrying: "update" or "open".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<&'static str>,
    /// The raw error line.
    pub detail: String,
}

impl std::fmt::Display for ProbeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.title, self.detail)
    }
}

impl std::error::Error for ProbeFailure {}

#[async_trait::async_trait]
pub trait DownloadBackend: Send + Sync {
    fn id(&self) -> &'static str;

    fn can_handle(&self, url: &str, sniff: Option<&Sniff>) -> Confidence;

    /// Torrent backends pause/resume through a session handle rather than by
    /// aborting the run task.
    fn is_torrent(&self) -> bool {
        false
    }

    /// Hosts whose *page* URLs this backend downloads (yt-dlp watch pages,
    /// Instagram posts…). The browser extension offers a page on one of these
    /// hosts as a detection directly, instead of trying to catch its media
    /// requests.
    fn page_hosts(&self) -> &'static [&'static str] {
        &[]
    }

    async fn probe_qualities(&self, _req: &DownloadReq) -> Result<Vec<QualityOption>> {
        Ok(Vec::new())
    }

    /// A thumbnail image for a page detection (no media file to decode a frame
    /// from). Returns `(image_url, square)` - `square` is `true` for an
    /// intrinsically 1:1 source (an Instagram profile picture / highlight
    /// cover) so the panel can size its slot to match instead of letterboxing.
    async fn thumbnail(&self, _req: &DownloadReq) -> Result<Option<(String, bool)>> {
        Ok(None)
    }

    /// Cheap, best-effort grouping metadata known *before* the download runs
    /// (e.g. from the URL alone, or a cache). Used to place queued/running
    /// entries in the per-plugin views; `run`'s `Outcome.meta` refines it after.
    async fn describe(&self, _req: &DownloadReq) -> EntryMeta {
        EntryMeta::default()
    }

    async fn run(&self, req: &DownloadReq, progress: Option<&ProgressTx>) -> Result<Outcome>;

    /// Called by the queue when the user pauses an entry, *after* the run task
    /// is aborted. A torrent's transfer lives in a background session that the
    /// abort doesn't touch, so it pauses it here. No-op for every other backend.
    async fn on_pause(&self, _url: &str) -> Result<()> {
        Ok(())
    }

    /// Called by the queue when the user removes an entry, *before* the on-disk
    /// artifacts are deleted (so a torrent session releases its file handles
    /// first — `remove_dir_all` fails on Windows otherwise).
    async fn on_remove(&self, _url: &str, _delete_files: bool) -> Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// backend_id <-> DownloadKind (for the three built-ins + downgrade compat)
// ---------------------------------------------------------------------------

pub fn backend_id_for_kind(kind: DownloadKind) -> &'static str {
    match kind {
        DownloadKind::Http => "http",
        DownloadKind::Hls => "hls",
        DownloadKind::Dash => "dash",
    }
}

pub fn kind_for_backend_id(id: &str) -> DownloadKind {
    match id {
        "hls" => DownloadKind::Hls,
        "dash" => DownloadKind::Dash,
        _ => DownloadKind::Http,
    }
}

/// Human-facing provider name. The three transport built-ins are all just
/// "Lüdd" (the engine); plugins show a friendly name.
pub fn provider_label(backend_id: &str) -> &str {
    match backend_id {
        "http" | "hls" | "dash" => "Lüdd",
        "ytdlp" => "yt-dlp",
        "instagram" => "Lüdd-Insta",
        "torrent" => "Lüdd-Torrent",
        "json" => "Lüdd-JSON",
        "docs" => "Lüdd-Docs",
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

pub struct BackendRegistry {
    backends: Vec<Arc<dyn DownloadBackend>>,
    client: HttpClient,
}

impl BackendRegistry {
    /// A registry with only the three transport built-ins.
    pub fn with_builtins(client: HttpClient) -> Self {
        Self {
            backends: vec![
                Arc::new(HttpBackend::new(client.clone())),
                Arc::new(HlsBackend::new(client.clone())),
                Arc::new(DashBackend::new(client.clone())),
            ],
            client,
        }
    }

    pub fn register(&mut self, backend: Arc<dyn DownloadBackend>) {
        self.backends.push(backend);
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn DownloadBackend>> {
        self.backends.iter().find(|b| b.id() == id).cloned()
    }

    /// The `http` backend, which is always registered and is the fallback.
    pub fn http(&self) -> Arc<dyn DownloadBackend> {
        self.get("http").expect("http backend is always registered")
    }

    /// Cheap, synchronous backend guess for display/grouping (no network sniff):
    /// host-routing override, then the best `can_handle(url, None)`, then `http`.
    pub fn quick_id(&self, url: &str, cfg: &BackendConfig) -> &'static str {
        if let Some(host) = host_of(url) {
            if let Some(route) = cfg.host_routing.iter().find(|r| host_matches(&host, &r.host_suffix)) {
                if let Some(b) = self.get(&route.backend_id) {
                    return b.id();
                }
            }
        }
        let mut best: Option<(Confidence, &'static str)> = None;
        for b in &self.backends {
            let c = b.can_handle(url, None);
            if best.as_ref().map_or(true, |(bc, _)| c > *bc) {
                best = Some((c, b.id()));
            }
        }
        best.map(|(_, id)| id).unwrap_or("http")
    }

    /// Human-facing provider labels for every registered backend, deduped,
    /// registration order (so "Lüdd" - the built-ins - comes first). Sent to
    /// the detection panel so it can list a provider even when it has 0 links.
    pub fn provider_labels(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for b in &self.backends {
            let label = provider_label(b.id()).to_string();
            if !out.contains(&label) {
                out.push(label);
            }
        }
        out
    }

    /// Union of every backend's [`DownloadBackend::page_hosts`], deduped. Sent
    /// to the extension so it knows which page URLs to offer as detections.
    pub fn page_hosts(&self) -> Vec<String> {
        let mut hosts: Vec<String> =
            self.backends.iter().flat_map(|b| b.page_hosts().iter().map(|s| s.to_string())).collect();
        hosts.sort();
        hosts.dedup();
        hosts
    }

    /// Resolve a URL to the backend that should handle it.
    ///
    /// 1. explicit `host_routing` override - exact host-suffix match wins.
    /// 2. `can_handle(url, None)` across all backends - any `Certain` wins.
    /// 3. if still below `Strong` and the URL looks like plain HTTP, sniff the
    ///    real extension once and re-ask with that.
    /// 4. fall back to `http`.
    pub async fn resolve(
        &self,
        url: &str,
        ctx: &RequestContext,
        cfg: &BackendConfig,
    ) -> Arc<dyn DownloadBackend> {
        if let Some(host) = host_of(url) {
            if let Some(route) = cfg.host_routing.iter().find(|r| host_matches(&host, &r.host_suffix)) {
                if let Some(backend) = self.get(&route.backend_id) {
                    return backend;
                }
            }
        }

        let mut best: Option<(Confidence, Arc<dyn DownloadBackend>)> = None;
        for backend in &self.backends {
            let c = backend.can_handle(url, None);
            if c == Confidence::Certain {
                return backend.clone();
            }
            if best.as_ref().map_or(true, |(bc, _)| c > *bc) {
                best = Some((c, backend.clone()));
            }
        }

        if best.as_ref().map_or(true, |(c, _)| *c < Confidence::Strong) {
            let sniff = Sniff {
                real_ext: crate::naming::resolve_real_extension(&self.client, url, ctx).await,
                content_type: None,
            };
            for backend in &self.backends {
                let c = backend.can_handle(url, Some(&sniff));
                if best.as_ref().map_or(true, |(bc, _)| c > *bc) {
                    best = Some((c, backend.clone()));
                }
            }
        }

        best.map(|(_, b)| b).unwrap_or_else(|| self.http())
    }
}

fn host_of(url: &str) -> Option<String> {
    let after = url.split_once("://")?.1;
    let authority = after.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    Some(host.split(':').next()?.to_ascii_lowercase())
}

fn host_matches(host: &str, suffix: &str) -> bool {
    let s = suffix.trim().trim_start_matches('.').to_ascii_lowercase();
    !s.is_empty() && (host == s || host.ends_with(&format!(".{s}")))
}

/// First absolute path to an executable named `name` found on `$PATH`
/// (trying the platform's executable extensions on Windows). Used to turn a
/// bare command name into the real location for the Settings status line.
pub(crate) fn which_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into())
        .split(';')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();
    #[cfg(not(windows))]
    let exts: Vec<String> = vec![String::new()];

    for dir in std::env::split_paths(&path) {
        // exact name first (covers an explicit extension or a unix binary)
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        for ext in &exts {
            if ext.is_empty() {
                continue;
            }
            let c = dir.join(format!("{name}{ext}"));
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Config (embedded in Settings.backends)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BackendConfig {
    /// Explicit yt-dlp binary; `None` => bundled, then PATH.
    pub ytdlp_path: Option<PathBuf>,
    pub instaloader_path: Option<PathBuf>,
    pub python_path: Option<PathBuf>,
    /// Lüdd-Insta primary download engine: `"custom"` (default, unset) | `"instaloader"`.
    pub instagram_engine_main: Option<String>,
    /// Lüdd-Insta fallback engine, tried when the primary fails at runtime:
    /// `"none"` (default, unset) | `"custom"` | `"instaloader"`.
    pub instagram_engine_fallback: Option<String>,
    /// Browser to pull cookies from for the extraction leg ("chrome", "firefox", …).
    pub cookies_from_browser: Option<String>,
    /// yt-dlp `--limit-rate` value (e.g. "2M", "500K"); `None` = unlimited.
    pub ytdlp_limit_rate: Option<String>,
    /// yt-dlp `-N` concurrent fragment downloads; `None` = yt-dlp's default (1).
    pub ytdlp_concurrent_fragments: Option<u32>,
    /// Manual host -> backend overrides.
    pub host_routing: Vec<HostRoute>,
    pub instagram: InstagramConfig,
    pub torrent: TorrentConfig,
}

/// Embedded BitTorrent engine (librqbit) settings. All optional; `None` = the
/// default noted per field. Bound at first use — a change needs an app restart.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TorrentConfig {
    /// Where torrents download to; blank => `Settings.download_dir`. Each
    /// torrent still gets its own sub-folder under this.
    pub download_dir: Option<PathBuf>,
    /// TCP/uTP + DHT listen port. `None` => 4240.
    pub listen_port: Option<u16>,
    /// `None` => true. DHT is required for magnet links.
    pub enable_dht: Option<bool>,
    /// `None` => true. UPnP / NAT-PMP port forwarding.
    pub enable_upnp: Option<bool>,
    /// Global download cap, KB/s. `None`/0 => unlimited.
    pub download_limit_kbps: Option<u32>,
    /// Global upload cap, KB/s. `None`/0 => unlimited.
    pub upload_limit_kbps: Option<u32>,
    /// Max connected peers per torrent. `None` => librqbit default.
    pub max_peers_per_torrent: Option<u32>,
    /// `None`/false => stop uploading at 100%. `true` => keep seeding until the
    /// entry is removed.
    pub seed_forever: Option<bool>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HostRoute {
    pub host_suffix: String,
    pub backend_id: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct InstagramConfig {
    /// Fallback session cookie for Add-box URLs. Extension-detected Instagram
    /// pages already carry the browser's cookies, so this is only needed when a
    /// URL is pasted by hand.
    pub session_cookie: Option<String>,
    /// Persisted-query ids. Seeded with the values from `../insta-graphql.md`
    /// so it works out of the box; Instagram rotates these every few weeks, at
    /// which point the user refreshes them in Settings.
    pub doc_id_shortcode: Option<String>,
    pub doc_id_timeline: Option<String>,
    pub query_hash_reels: Option<String>,
    pub app_id: String,

    // --- custom-engine rate limiting ---
    /// Pace preset: `"gentle" | "normal" | "fast" | "manual"`. `None` = normal.
    /// A preset seeds the three values below; an explicit value always wins.
    pub pace: Option<String>,
    /// Delay between profile-grid pages (ms).
    pub page_delay_ms: Option<u64>,
    /// Delay between CDN item fetches (ms).
    pub item_delay_ms: Option<u64>,
    /// Simultaneous Instagram downloads (clamped 1..=3).
    pub max_concurrent: Option<usize>,
    /// Cap on a whole-profile crawl; `None` = crawl everything.
    pub max_posts: Option<usize>,
}

impl Default for InstagramConfig {
    fn default() -> Self {
        Self {
            session_cookie: None,
            // insta-graphql.md §4.3 / §4.2 - observed 2025-2026, will drift.
            doc_id_shortcode: Some("24368985919464652".to_string()),
            doc_id_timeline: Some("8759034877476257".to_string()),
            // Stories now use the REST reels_media endpoint, not this hash.
            query_hash_reels: None,
            app_id: "936619743392459".to_string(),
            pace: None,
            page_delay_ms: None,
            item_delay_ms: None,
            max_concurrent: None,
            max_posts: None,
        }
    }
}

impl InstagramConfig {
    /// Resolved `(page_delay, item_delay, concurrency)` for the custom engine:
    /// the pace preset's base values, each overridden by an explicit field.
    pub fn pace_values(&self) -> (std::time::Duration, std::time::Duration, usize) {
        let (pg, it, cc) = match self.pace.as_deref() {
            Some("gentle") => (5000u64, 800u64, 1usize),
            Some("fast") => (800, 100, 3),
            _ => (2000, 300, 2), // normal / manual / unset
        };
        let pg = self.page_delay_ms.unwrap_or(pg);
        let it = self.item_delay_ms.unwrap_or(it);
        let cc = self.max_concurrent.unwrap_or(cc).clamp(1, 3);
        (std::time::Duration::from_millis(pg), std::time::Duration::from_millis(it), cc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_of_strips_scheme_port_and_path() {
        assert_eq!(host_of("https://www.youtube.com:443/watch?v=x").as_deref(), Some("www.youtube.com"));
        assert_eq!(host_of("http://Example.COM/a/b").as_deref(), Some("example.com"));
    }

    #[test]
    fn host_matches_is_suffix_aware() {
        assert!(host_matches("www.youtube.com", "youtube.com"));
        assert!(host_matches("youtube.com", "youtube.com"));
        assert!(host_matches("cdn.instagram.com", ".instagram.com"));
        assert!(!host_matches("notyoutube.com", "youtube.com"));
        assert!(!host_matches("youtube.com.evil.com", "youtube.com"));
    }

    #[test]
    fn backend_config_torrent_serde_roundtrip() {
        // Old file with no `torrent` key still loads.
        let old: BackendConfig = serde_json::from_str(r#"{"ytdlp_path":null}"#).unwrap();
        assert!(old.torrent.download_dir.is_none());
        assert_eq!(old.torrent.seed_forever, None);

        let mut cfg = BackendConfig::default();
        cfg.torrent.listen_port = Some(51413);
        cfg.torrent.seed_forever = Some(true);
        cfg.torrent.upload_limit_kbps = Some(2000);
        let s = serde_json::to_string(&cfg).unwrap();
        let back: BackendConfig = serde_json::from_str(&s).unwrap();
        assert_eq!(back.torrent.listen_port, Some(51413));
        assert_eq!(back.torrent.seed_forever, Some(true));
        assert_eq!(back.torrent.upload_limit_kbps, Some(2000));
    }

    #[test]
    fn instagram_pace_values_preset_and_overrides() {
        use std::time::Duration;
        let normal = InstagramConfig::default();
        assert_eq!(
            normal.pace_values(),
            (Duration::from_millis(2000), Duration::from_millis(300), 2)
        );

        let mut gentle = InstagramConfig::default();
        gentle.pace = Some("gentle".into());
        assert_eq!(gentle.pace_values().2, 1);
        assert_eq!(gentle.pace_values().0, Duration::from_millis(5000));

        let mut manual = InstagramConfig::default();
        manual.pace = Some("fast".into());
        manual.page_delay_ms = Some(1234);
        manual.max_concurrent = Some(9); // clamps to 3
        let (pg, it, cc) = manual.pace_values();
        assert_eq!((pg, it, cc), (Duration::from_millis(1234), Duration::from_millis(100), 3));
    }

    #[tokio::test]
    async fn resolve_picks_hls_for_m3u8_and_falls_back_to_http() {
        let reg = BackendRegistry::with_builtins(HttpClient::new().unwrap());
        let cfg = BackendConfig::default();
        let ctx = RequestContext::default();
        assert_eq!(reg.resolve("https://x/y.m3u8", &ctx, &cfg).await.id(), "hls");
        assert_eq!(reg.resolve("https://x/y.mpd", &ctx, &cfg).await.id(), "dash");
        assert_eq!(reg.resolve("https://x/y.bin?foo=1", &ctx, &cfg).await.id(), "http");
    }

    #[tokio::test]
    async fn host_routing_override_wins() {
        let reg = BackendRegistry::with_builtins(HttpClient::new().unwrap());
        let cfg = BackendConfig {
            host_routing: vec![HostRoute { host_suffix: "example.com".into(), backend_id: "dash".into() }],
            ..Default::default()
        };
        assert_eq!(reg.resolve("https://foo.example.com/x.m3u8", &RequestContext::default(), &cfg).await.id(), "dash");
    }
}
