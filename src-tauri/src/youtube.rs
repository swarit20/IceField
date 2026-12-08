use anyhow::{bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    sync::watch,
};

use crate::engine::{telemetry::Snapshot, Engine};
use crate::media_accel::{
    choose_parallel_plan, merge_http_headers, try_parallel_media_download, AccelCounters,
    AccelPlan, ParallelOutcome, StallPolicy, StreamSpec,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);
const THUMB_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_THUMB_BYTES: usize = 2 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const YOUTUBE_EXTRACTOR_ARGS: &str = "youtube:player_client=tv,web_embedded,mweb,web";
const SF_PROG_DOWNLOAD_TEMPLATE: &str = "download:SF_PROG:%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s|%(progress.filename)s";
const SF_PROG_POSTPROCESS_TEMPLATE: &str =
    "postprocess:SF_POST:%(progress.status)s|%(progress.postprocessor,postprocessor)s";
const RESOLUTION_BUCKETS: &[(u32, &str)] = &[
    (2160, "4K (2160p)"),
    (1440, "1440p"),
    (1080, "1080p"),
    (720, "720p"),
    (480, "480p"),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "detail")]
pub enum YouTubeError {
    AgeRestricted,
    GeoBlocked,
    RateLimited403,
    PrivateVideo,
    EngineMissing(String),
    TimedOut,
    CommandFailed(String),
}

impl fmt::Display for YouTubeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AgeRestricted => write!(
                f,
                "This YouTube video is age-restricted and requires signing in to confirm your age."
            ),
            Self::GeoBlocked => write!(
                f,
                "This video is blocked in your country or region by the uploader or YouTube."
            ),
            Self::RateLimited403 => write!(
                f,
                "YouTube temporarily rate-limited or blocked this request (HTTP 403). Try again shortly."
            ),
            Self::PrivateVideo => write!(
                f,
                "This YouTube video is private and cannot be downloaded without access."
            ),
            Self::EngineMissing(bin) => write!(
                f,
                "SignalField could not run {bin}. Install it on PATH or reinstall the bundled media tools."
            ),
            Self::TimedOut => write!(
                f,
                "Timed out after 60 seconds while fetching YouTube video details."
            ),
            Self::CommandFailed(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for YouTubeError {}

pub fn classify_ytdlp_error(stderr: &str) -> YouTubeError {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("yt-dlp not found") {
        return YouTubeError::EngineMissing("yt-dlp".into());
    }
    if lower.contains("ffmpeg not found")
        || lower.contains("ffmpeg is not installed")
        || lower.contains("ffprobe and ffmpeg not found")
        || lower.contains("ffprobe and avprobe not found")
        || (lower.contains("ffmpeg/avconv") && lower.contains("not found"))
    {
        return YouTubeError::EngineMissing("ffmpeg".to_string());
    }
    if lower.contains("private video")
        || lower.contains("this video is private")
        || lower.contains("granted access to this video")
    {
        return YouTubeError::PrivateVideo;
    }
    if lower.contains("confirm your age")
        || lower.contains("age-restricted")
        || lower.contains("age restricted")
        || lower.contains("inappropriate for some users")
        || lower.contains("verify your age")
    {
        return YouTubeError::AgeRestricted;
    }
    if lower.contains("not made this video available in your country")
        || lower.contains("blocked it in your country")
        || lower.contains("not available in your country")
        || lower.contains("available in your region")
        || lower.contains("geo-restricted")
        || lower.contains("geo restricted")
        || lower.contains("geoblocked")
        || lower.contains("geo blocked")
        || lower.contains("uploader has not made this video available")
    {
        return YouTubeError::GeoBlocked;
    }
    if lower.contains("http error 403")
        || lower.contains("403: forbidden")
        || lower.contains("403 forbidden")
        || lower.contains("status code 403")
        || lower.contains("http error 429")
        || lower.contains("too many requests")
        || lower.contains("rate-limited")
        || lower.contains("rate limited")
        || lower.contains("rate limit")
        || lower.contains("not a bot")
    {
        return YouTubeError::RateLimited403;
    }

    let message = if lower.contains("no space left")
        || lower.contains("disk full")
        || lower.contains("not enough space")
    {
        "The destination drive is full. Free some space and try again."
    } else if lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("connection reset")
    {
        "The network connection timed out or was interrupted. Try again."
    } else if lower.contains("sign in") || lower.contains("login required") {
        "YouTube requires sign-in to access this video."
    } else if lower.contains("unavailable") || lower.contains("has been removed") {
        "This video is unavailable. Check the video link."
    } else if lower.contains("ffmpeg") || lower.contains("postprocessing") || lower.contains("mux")
    {
        "Media conversion failed. Check available disk space and try another format."
    } else if lower.contains("format is not available") {
        "This format is no longer available. Refresh the video details."
    } else {
        "The media download failed. Check the link and try again."
    };
    YouTubeError::CommandFailed(message.into())
}

#[derive(Clone, Copy, Serialize)]
pub struct QueueProgress {
    pub percent: f64,
    pub received: u64,
    pub total: Option<u64>,
    pub eta_secs: Option<u64>,
    pub muxing: bool,
    pub retrying: bool,
}

// Sample byte deltas at the IPC cadence. Smoothing uses elapsed time so it
// behaves the same across stream boundaries and irregular progress reports.
struct RateMeter {
    at: Instant,
    bytes: u64,
    smoothed: f64,
}

impl RateMeter {
    fn reset(&mut self, now: Instant) {
        self.at = now;
        self.bytes = 0;
        self.smoothed = 0.0;
    }

    fn sample_raw(
        &mut self,
        now: Instant,
        received: u64,
        combined_total: u64,
        percent: f64,
        muxing: bool,
        retrying: bool,
    ) -> QueueProgress {
        let elapsed = now.duration_since(self.at).as_secs_f64();
        if elapsed > 0.0 {
            let rate = received.saturating_sub(self.bytes) as f64 / elapsed;
            let weight = if self.smoothed == 0.0 {
                1.0
            } else {
                1.0 - (-elapsed / 2.0).exp()
            };
            self.smoothed += weight * (rate - self.smoothed);
        }
        self.at = now;
        self.bytes = received;
        let total = (combined_total > 0 && combined_total >= received).then_some(combined_total);
        let eta_secs = total
            .filter(|_| !muxing && !retrying && self.smoothed >= 1.0)
            .map(|t| ((t - received) as f64 / self.smoothed).ceil() as u64);
        QueueProgress {
            percent,
            received,
            total,
            eta_secs,
            muxing,
            retrying,
        }
    }

    fn sample(&mut self, now: Instant, p: &ProgressNormalizer) -> QueueProgress {
        self.sample_raw(
            now,
            p.received(),
            p.combined_total,
            p.percent,
            p.stage == DownloadStage::Muxing,
            false,
        )
    }
}

#[derive(Clone)]
pub(crate) struct CachedProbe {
    pub specs: HashMap<String, StreamSpec>,
    pub is_youtube: bool,
    pub site_name: String,
    pub site_domain: String,
    pub cached_at: Instant,
}

const PROBE_CACHE_TTL: Duration = Duration::from_secs(900);
const MAX_PROBE_CACHE: usize = 32;

struct YoutubeJob {
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
    progress: Option<QueueProgress>,
}

#[derive(Default)]
struct Jobs {
    closing: bool,
    next_probe: i64,
    active: HashMap<i64, YoutubeJob>,
    probe_cache: HashMap<String, CachedProbe>,
}

pub struct JobCompletionGuard {
    jobs: Arc<std::sync::Mutex<Jobs>>,
    id: i64,
    done_tx: watch::Sender<bool>,
}

impl Drop for JobCompletionGuard {
    fn drop(&mut self) {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.active.remove(&self.id);
        self.done_tx.send_replace(true);
    }
}

#[derive(Default)]
pub struct YoutubeState {
    jobs: Arc<std::sync::Mutex<Jobs>>,
}

impl YoutubeState {
    fn register(&self, id: i64) -> Result<(watch::Receiver<bool>, JobCompletionGuard), String> {
        let mut jobs = self.jobs.lock().unwrap();
        // Download row IDs are positive; probes have no queue row.
        let id = if id == 0 {
            jobs.next_probe -= 1;
            jobs.next_probe
        } else {
            id
        };
        if jobs.closing {
            return Err("SignalField is closing.".into());
        }
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);
        jobs.active.insert(
            id,
            YoutubeJob {
                cancel_tx,
                done_rx,
                progress: None,
            },
        );
        Ok((
            cancel_rx,
            JobCompletionGuard {
                jobs: self.jobs.clone(),
                id,
                done_tx,
            },
        ))
    }

    pub fn progress(&self) -> HashMap<i64, QueueProgress> {
        self.jobs
            .lock()
            .unwrap()
            .active
            .iter()
            .filter_map(|(&id, j)| Some((id, j.progress?)))
            .collect()
    }

    fn set_progress(&self, id: i64, progress: QueueProgress) {
        if let Some(j) = self.jobs.lock().unwrap().active.get_mut(&id) {
            j.progress = Some(progress);
        }
    }

    pub(crate) fn cache_probe(&self, url: &str, entry: CachedProbe) {
        let mut jobs = self.jobs.lock().unwrap();
        let now = Instant::now();
        jobs.probe_cache
            .retain(|_, v| now.duration_since(v.cached_at) < PROBE_CACHE_TTL);
        if jobs.probe_cache.len() >= MAX_PROBE_CACHE {
            jobs.probe_cache.clear();
        }
        jobs.probe_cache.insert(url.to_owned(), entry);
    }

    pub(crate) fn cached_probe(&self, url: &str) -> Option<CachedProbe> {
        let mut jobs = self.jobs.lock().unwrap();
        let now = Instant::now();
        jobs.probe_cache
            .retain(|_, v| now.duration_since(v.cached_at) < PROBE_CACHE_TTL);
        jobs.probe_cache.get(url).cloned()
    }

    pub async fn cancel(&self, id: i64) -> bool {
        let mut done = {
            let jobs = self.jobs.lock().unwrap();
            let Some(job) = jobs.active.get(&id) else {
                return false;
            };
            job.cancel_tx.send_replace(true);
            job.done_rx.clone()
        };
        let _ = done.wait_for(|&finished| finished).await;
        true
    }

    pub async fn shutdown(&self) {
        let receivers: Vec<_> = {
            let mut jobs = self.jobs.lock().unwrap();
            jobs.closing = true;
            jobs.active
                .values()
                .map(|job| {
                    job.cancel_tx.send_replace(true);
                    job.done_rx.clone()
                })
                .collect()
        };
        for mut done in receivers {
            let _ = done.wait_for(|&finished| finished).await;
        }
    }
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeVideoOption {
    pub height: u32,
    pub label: String,
    pub mp4_selector: Option<String>,
    pub webm_selector: Option<String>,
    pub mp4_bytes: Option<u64>,
    pub webm_bytes: Option<u64>,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeAudioOption {
    pub format: String,
    pub label: String,
    pub quality: String,
    pub selector: Option<String>,
    pub transfer_bytes: Option<u64>,
    pub estimated_bytes: Option<u64>,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeProbe {
    pub url: String,
    pub title: String,
    pub uploader: Option<String>,
    pub duration_seconds: Option<u64>,
    pub duration_text: String,
    pub thumbnail_data_url: Option<String>,
    pub default_output_dir: String,
    pub is_youtube: bool,
    pub site_name: String,
    pub site_domain: String,
    pub video_options: Vec<YouTubeVideoOption>,
    pub audio_options: Vec<YouTubeAudioOption>,
}

#[derive(Clone, Serialize, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MediaProbeOutcome {
    Media { probe: Box<YouTubeProbe> },
    Fallback { url: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeDownloadRequest {
    pub selector: Option<String>,
    pub transfer_bytes: Option<u64>,
    pub url: String,
    pub media_type: String,
    pub resolution: Option<u32>,
    pub format: String,
    pub output_dir: String,
    pub title: Option<String>,
    pub estimated_bytes: Option<u64>,
}

#[derive(Deserialize)]
struct RawThumb {
    url: Option<String>,
}

#[derive(Deserialize)]
struct RawFormat {
    #[serde(default)]
    has_drm: serde_json::Value,
    format_id: Option<String>,
    url: Option<String>,
    protocol: Option<String>,
    http_headers: Option<HashMap<String, String>>,
    vcodec: Option<String>,
    acodec: Option<String>,
    height: Option<u32>,
    ext: Option<String>,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
    tbr: Option<f64>,
    vbr: Option<f64>,
    abr: Option<f64>,
}

#[derive(Deserialize)]
struct RawProbe {
    extractor_key: Option<String>,
    webpage_url: Option<String>,
    http_headers: Option<HashMap<String, String>>,
    title: Option<String>,
    uploader: Option<String>,
    channel: Option<String>,
    duration: Option<f64>,
    duration_string: Option<String>,
    thumbnail: Option<String>,
    thumbnails: Option<Vec<RawThumb>>,
    formats: Option<Vec<RawFormat>>,
}

#[derive(Debug, PartialEq)]
enum SfProgKind {
    Download {
        finished: bool,
        downloaded: Option<u64>,
        total: Option<u64>,
        estimate: Option<u64>,
        stream: Option<String>,
    },
    PostProcess {
        finished: bool,
    },
}

#[derive(Debug, PartialEq)]
enum ParsedLine {
    SfProg(SfProgKind),
    PostProcessing,
    Other,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

const DIRECT_FILE_EXTENSIONS: &[&str] = &[
    ".exe", ".msi", ".zip", ".rar", ".7z", ".tar", ".gz", ".iso", ".apk", ".dmg", ".pkg", ".deb",
    ".rpm", ".pdf", ".bin",
];

fn is_youtube_host(host: &str) -> bool {
    matches!(
        host.trim_end_matches('.').to_ascii_lowercase().as_str(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be"
    )
}

pub fn should_bypass_media_probe(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return true;
    }
    let Ok(parsed) = reqwest::Url::parse(trimmed) else {
        return true;
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.has_host()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return true;
    }
    if is_youtube_url(trimmed) {
        return false;
    }
    if crate::resolvers::is_landing_link(trimmed) || crate::resolvers::is_filehost_url(&parsed) {
        return true;
    }
    let path_lower = parsed.path().to_ascii_lowercase();
    DIRECT_FILE_EXTENSIONS
        .iter()
        .any(|ext| path_lower.ends_with(ext))
}

pub fn normalize_media_url(raw: &str) -> Result<String> {
    if is_youtube_url(raw) {
        return normalize_youtube_url(raw);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        bail!("Enter a valid HTTP or HTTPS URL.");
    }
    let parsed = reqwest::Url::parse(trimmed).context("Enter a valid HTTP or HTTPS URL.")?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
        bail!("Only HTTP and HTTPS links are supported.");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("Links cannot include embedded credentials.");
    }
    Ok(parsed.to_string())
}

fn root_domain_from_host(host: &str) -> String {
    let clean = host
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let stripped = clean.strip_prefix("www.").unwrap_or(&clean);
    if stripped.parse::<std::net::IpAddr>().is_ok() || stripped == "localhost" {
        return stripped.to_owned();
    }
    let parts: Vec<&str> = stripped.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        return stripped.to_owned();
    }
    let sld = parts[parts.len() - 2];
    let tld = parts[parts.len() - 1];
    let multi_label_tld = matches!(sld, "co" | "com" | "org" | "net" | "gov" | "edu" | "ac")
        && tld.len() == 2;
    let keep = if multi_label_tld && parts.len() >= 3 { 3 } else { 2 };
    parts[parts.len() - keep..].join(".")
}

fn format_extractor_name(key: &str) -> Option<String> {
    let trimmed = key.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("generic")
        || trimmed.to_ascii_lowercase().starts_with("generic+")
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let known = if lower.starts_with("vimeo") {
        Some("Vimeo")
    } else if lower == "reddit" || lower == "redditr" {
        Some("Reddit")
    } else if lower.starts_with("twitch") {
        Some("Twitch")
    } else if lower.starts_with("tiktok") {
        Some("TikTok")
    } else if lower == "twitter" || lower == "x" {
        Some("Twitter")
    } else if lower.starts_with("soundcloud") {
        Some("SoundCloud")
    } else if lower.starts_with("bilibili") {
        Some("Bilibili")
    } else if lower.starts_with("instagram") {
        Some("Instagram")
    } else if lower.starts_with("dailymotion") {
        Some("Dailymotion")
    } else if lower.starts_with("facebook") {
        Some("Facebook")
    } else if lower.starts_with("rumble") {
        Some("Rumble")
    } else if lower.starts_with("odysee") {
        Some("Odysee")
    } else if lower.starts_with("kick") {
        Some("Kick")
    } else if lower.starts_with("loom") {
        Some("Loom")
    } else if lower.starts_with("streamable") {
        Some("Streamable")
    } else {
        None
    };
    if let Some(name) = known {
        return Some(name.to_owned());
    }
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    let rest: String = chars.collect();
    Some(format!("{}{rest}", first.to_uppercase()))
}

pub(crate) fn extract_site_branding(
    input_url: &str,
    webpage_url: Option<&str>,
    extractor_key: Option<&str>,
) -> (bool, String, String) {
    let effective = webpage_url
        .map(str::trim)
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        .unwrap_or(input_url);
    let eff_parsed = reqwest::Url::parse(effective).ok();
    let in_parsed = reqwest::Url::parse(input_url.trim()).ok();

    let is_yt = in_parsed
        .as_ref()
        .and_then(|u| u.host_str())
        .is_some_and(is_youtube_host)
        || eff_parsed
            .as_ref()
            .and_then(|u| u.host_str())
            .is_some_and(is_youtube_host)
        || extractor_key.is_some_and(|k| k.trim().to_ascii_lowercase().starts_with("youtube"));

    let raw_host = eff_parsed
        .as_ref()
        .or(in_parsed.as_ref())
        .and_then(|u| u.host_str())
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();

    let site_domain = if raw_host.is_empty() {
        String::new()
    } else if is_yt {
        if raw_host == "youtu.be" || raw_host == "youtube.com" {
            "www.youtube.com".to_owned()
        } else {
            raw_host.clone()
        }
    } else {
        raw_host.strip_prefix("www.").unwrap_or(&raw_host).to_owned()
    };

    let site_name = if is_yt {
        "YouTube".to_owned()
    } else if let Some(named) = extractor_key.and_then(format_extractor_name) {
        named
    } else {
        root_domain_from_host(&raw_host)
    };

    (is_yt, site_name, site_domain)
}

pub fn is_youtube_url(raw: &str) -> bool {
    normalize_youtube_url(raw).is_ok()
}

pub fn normalize_youtube_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        bail!("Enter a valid YouTube link.");
    }
    let parsed = reqwest::Url::parse(trimmed).context("Enter a valid YouTube link.")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("Only HTTP and HTTPS YouTube links are supported.");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("YouTube links cannot include credentials.");
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let path = parsed.path();
    let id = match host.as_str() {
        "youtu.be" => Some(path.trim_matches('/').to_owned()),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            if path == "/watch" {
                parsed
                    .query_pairs()
                    .find(|(k, _)| k == "v")
                    .map(|(_, v)| v.into_owned())
            } else {
                path.strip_prefix("/shorts/")
                    .or_else(|| path.strip_prefix("/live/"))
                    .map(|s| s.trim_end_matches('/').to_owned())
            }
        }
        _ => None,
    };
    let id = id
        .filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        })
        .context("Paste a direct YouTube, Shorts, or YouTube Music video link.")?;
    Ok(format!("https://www.youtube.com/watch?v={id}"))
}

fn target_triple() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "aarch64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "aarch64-apple-darwin"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "x86_64-apple-darwin"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "x86_64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "aarch64-unknown-linux-gnu"
    }
}

fn exe_suffix() -> &'static str {
    if cfg!(windows) {
        ".exe"
    } else {
        ""
    }
}

fn sidecar_search_paths(
    app_data_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    resource_dir: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
    base_name: &str,
) -> Vec<PathBuf> {
    let suffix = exe_suffix();
    let triple = target_triple();
    let plain = format!("{base_name}{suffix}");
    let tripled = format!("{base_name}-{triple}{suffix}");
    let mut out = Vec::new();

    // Check app_data_dir()/bin/ first so user-updated binaries override bundled sidecars.
    if let Some(data_dir) = app_data_dir {
        let bin_dir = data_dir.join("bin");
        out.push(bin_dir.join(&plain));
        out.push(bin_dir.join(&tripled));
    }

    if let Some(dir) = exe_dir {
        out.push(dir.join(&plain));
        out.push(dir.join(&tripled));
    }
    if let Some(res) = resource_dir {
        out.push(res.join(&plain));
        out.push(res.join("bin").join(&plain));
        out.push(res.join(&tripled));
        out.push(res.join("bin").join(&tripled));
    }
    #[cfg(debug_assertions)]
    {
        let manifest_bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("bin");
        out.push(manifest_bin.join(&tripled));
        out.push(manifest_bin.join(&plain));
    }
    if let Some(path_env) = path_env {
        for dir in std::env::split_paths(path_env) {
            if dir.is_absolute() {
                out.push(dir.join(&plain));
            }
        }
    }
    #[cfg(target_os = "macos")]
    for dir in [Path::new("/opt/homebrew/bin"), Path::new("/usr/local/bin")] {
        let candidate = dir.join(&plain);
        if !out.contains(&candidate) {
            out.push(candidate);
        }
        let tripled_candidate = dir.join(&tripled);
        if !out.contains(&tripled_candidate) {
            out.push(tripled_candidate);
        }
    }
    out
}

#[cfg(test)]
fn resolve_from_paths(
    candidates: impl IntoIterator<Item = PathBuf>,
    base_name: &str,
) -> std::result::Result<PathBuf, YouTubeError> {
    candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| YouTubeError::EngineMissing(base_name.to_string()))
}

fn sidecar_candidates(app: &AppHandle, base_name: &str) -> Vec<PathBuf> {
    let app_data_dir = app.path().app_data_dir().ok();
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(Path::parent);
    let resource_dir = app.path().resource_dir().ok();
    let path_env = std::env::var_os("PATH");
    sidecar_search_paths(
        app_data_dir.as_deref(),
        exe_dir,
        resource_dir.as_deref(),
        path_env.as_deref(),
        base_name,
    )
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let filename = format!("{name}{}", exe_suffix());
    if let Some(path_env) = std::env::var_os("PATH") {
        if let Some(found) = std::env::split_paths(&path_env)
            .map(|dir| dir.join(&filename))
            .find(|candidate| candidate.is_file())
        {
            return Some(found);
        }
    }
    #[cfg(target_os = "macos")]
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let candidate = Path::new(dir).join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn apply_js_runtime(cmd: &mut Command) {
    if find_on_path("deno").is_some() {
        return;
    }
    if let Some(node) = find_on_path("node") {
        cmd.args(["--js-runtimes", &format!("node:{}", node.display())]);
    }
}

async fn ensure_sidecar(
    app: &AppHandle,
    name: &str,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<PathBuf, YouTubeError> {
    let flag = if name == "ffmpeg" {
        "-version"
    } else {
        "--version"
    };
    for candidate in sidecar_candidates(app, name)
        .into_iter()
        .filter(|p| p.is_file())
    {
        let mut cmd = spawn_hidden_command(&candidate);
        cmd.arg(flag).stdout(Stdio::null()).stderr(Stdio::null());
        let Ok(mut child) = cmd.spawn() else { continue };
        tokio::select! {
            _ = cancel.changed() => {
                terminate_and_reap_child(&mut child).await;
                return Err(YouTubeError::CommandFailed("SignalField is closing.".into()));
            }
            result = tokio::time::timeout(PROBE_TIMEOUT, child.wait()) => match result {
                Ok(Ok(status)) if status.success() => return Ok(candidate),
                Err(_) => terminate_and_reap_child(&mut child).await,
                _ => {}
            },
        }
    }
    Err(YouTubeError::EngineMissing(name.to_owned()))
}

#[cfg(target_os = "macos")]
fn macos_enriched_path() -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let p = PathBuf::from(extra);
        if !dirs.iter().any(|d| d == &p) {
            dirs.push(p);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".into())
}

fn spawn_hidden_command(binary: &Path) -> Command {
    let mut cmd = Command::new(binary);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    #[cfg(target_os = "macos")]
    cmd.env("PATH", macos_enriched_path());
    #[cfg(unix)]
    unsafe {
        // Put child and any subprocesses (ffmpeg/js-runtime) in an isolated process group.
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

#[cfg(windows)]
fn build_taskkill_args(pid: u32) -> [String; 4] {
    [
        "/F".to_string(),
        "/T".to_string(),
        "/PID".to_string(),
        pid.to_string(),
    ]
}

async fn kill_process_tree(pid: Option<u32>) {
    let Some(pid) = pid.filter(|&p| p > 0) else {
        return;
    };
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.args(build_taskkill_args(pid))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = cmd.status().await;
    }
    #[cfg(unix)]
    {
        if let Ok(pgid) = i32::try_from(pid) {
            if pgid > 0 {
                unsafe {
                    if libc::killpg(pgid, libc::SIGTERM) != 0 {
                        let _ = libc::kill(pgid, libc::SIGTERM);
                    }
                }
            }
        }
    }
}

async fn terminate_and_reap_child(child: &mut tokio::process::Child) {
    let pid = child.id();
    kill_process_tree(pid).await;
    #[cfg(unix)]
    {
        if tokio::time::timeout(Duration::from_millis(350), child.wait())
            .await
            .is_err()
        {
            if let Some(pgid) = pid.and_then(|p| i32::try_from(p).ok()).filter(|&p| p > 0) {
                unsafe {
                    let _ = libc::killpg(pgid, libc::SIGKILL);
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
    #[cfg(not(unix))]
    {
        if tokio::time::timeout(Duration::from_millis(500), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

fn build_probe_args(url: &str) -> Vec<String> {
    let mut args = Vec::new();
    if is_youtube_url(url) {
        args.push("--extractor-args".to_string());
        args.push(YOUTUBE_EXTRACTOR_ARGS.to_string());
    }
    args.extend([
        "--ignore-config".to_string(),
        "-J".to_string(),
        "--no-playlist".to_string(),
        "--no-warnings".to_string(),
        "--force-ipv4".to_string(),
        "--skip-download".to_string(),
        url.to_string(),
    ]);
    args
}

fn build_download_args_with_opts(
    url: &str,
    ffmpeg_bin: &Path,
    is_video: bool,
    resolution: u32,
    format: &str,
    template: &str,
    selected: Option<&str>,
    force_ipv4: bool,
) -> Vec<String> {
    let mut args = Vec::new();
    if is_youtube_url(url) {
        args.push("--extractor-args".to_string());
        args.push(YOUTUBE_EXTRACTOR_ARGS.to_string());
    }
    args.extend([
        "--ignore-config".to_string(),
        "--no-colors".to_string(),
        "--retries".to_string(),
        "5".to_string(),
        "--fragment-retries".to_string(),
        "5".to_string(),
        "--retry-sleep".to_string(),
        "linear=1::2".to_string(),
        "--concurrent-fragments".to_string(),
        "12".to_string(),
        "--http-chunk-size".to_string(),
        "10M".to_string(),
        "--buffer-size".to_string(),
        "64K".to_string(),
        "--newline".to_string(),
        "--progress".to_string(),
        "--progress-template".to_string(),
        SF_PROG_DOWNLOAD_TEMPLATE.to_string(),
        "--progress-template".to_string(),
        SF_PROG_POSTPROCESS_TEMPLATE.to_string(),
        "--no-playlist".to_string(),
        "--no-continue".to_string(),
        "--no-part".to_string(),
        "--ffmpeg-location".to_string(),
        ffmpeg_bin.to_string_lossy().into_owned(),
    ]);
    if force_ipv4 {
        args.push("--force-ipv4".to_string());
    }
    if is_video {
        let selector =
            format!("bestvideo[height<=?{resolution}]+bestaudio/best[height<=?{resolution}]/best");
        args.push("-f".to_string());
        args.push(selected.map(str::to_owned).unwrap_or(selector));
        args.extend(["--remux-video".into(), format.to_owned()]);
        args.push("--merge-output-format".to_string());
        args.push(format.to_string());
        args.push("--postprocessor-args".to_string());
        args.push("Merger:-c copy".to_string());
    } else {
        args.extend(["-f".into(), selected.unwrap_or("bestaudio/best").into()]);
        args.push("-x".to_string());
        args.push("--audio-format".to_string());
        args.push(format.to_string());
        args.push("--audio-quality".to_string());
        args.push("0".to_string());
    }
    args.push("-o".to_string());
    args.push(template.to_string());
    args.push(url.to_string());
    args
}

#[cfg(test)]
fn build_download_args(
    url: &str,
    ffmpeg_bin: &Path,
    is_video: bool,
    resolution: u32,
    format: &str,
    template: &str,
    selected: Option<&str>,
) -> Vec<String> {
    build_download_args_with_opts(
        url,
        ffmpeg_bin,
        is_video,
        resolution,
        format,
        template,
        selected,
        false,
    )
}

fn format_duration(seconds: Option<f64>, fallback: Option<&str>) -> String {
    if let Some(secs) = seconds.filter(|s| s.is_finite() && *s > 0.0) {
        let total = secs.round() as u64;
        let h = total / 3600;
        let m = (total % 3600) / 60;
        let s = total % 60;
        return if h > 0 {
            format!("{h}:{m:02}:{s:02}")
        } else {
            format!("{m}:{s:02}")
        };
    }
    fallback
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown")
        .to_string()
}

fn estimate_stream_bytes(fmt: &RawFormat, duration_secs: Option<f64>) -> Option<u64> {
    if let Some(exact) = fmt.filesize.filter(|&n| n > 0) {
        return Some(exact);
    }
    if let Some(approx) = fmt.filesize_approx.filter(|&n| n > 0) {
        return Some(approx);
    }
    let dur = duration_secs.filter(|d| d.is_finite() && *d > 0.0)?;
    let kbps = fmt
        .tbr
        .or(fmt.vbr)
        .or(fmt.abr)
        .filter(|r| r.is_finite() && *r > 0.0)?;
    Some(((kbps * 1000.0 / 8.0) * dur).round() as u64)
}

fn is_video_format(f: &&RawFormat) -> bool {
    if f.vcodec.as_deref().is_some_and(|c| c != "none") {
        return true;
    }
    f.vcodec.is_none()
        && (f.height.is_some()
            || matches!(
                f.ext.as_deref().map(|s| s.to_ascii_lowercase()).as_deref(),
                Some("mp4" | "webm" | "mov" | "m4v" | "mkv" | "flv")
            ))
}

fn is_audio_format(f: &&RawFormat) -> bool {
    if f.acodec.as_deref().is_some_and(|c| c != "none") {
        return true;
    }
    f.vcodec.is_none()
        && f.acodec.is_none()
        && matches!(
            f.ext.as_deref().map(|s| s.to_ascii_lowercase()).as_deref(),
            Some("mp4" | "webm" | "mov" | "m4v" | "mkv" | "m4a" | "mp3" | "opus" | "ogg" | "wav" | "aac")
        )
}

fn build_probe_options(
    formats: &[RawFormat],
    duration_secs: Option<f64>,
) -> (Vec<YouTubeVideoOption>, Vec<YouTubeAudioOption>, bool) {
    let has_video = is_video_format;
    let has_audio = is_audio_format;
    let has_media = formats.iter().any(|f| has_video(&f) || has_audio(&f));

    let best_audio = |prefer_ext: Option<&str>| -> Option<&RawFormat> {
        let audio_only: Vec<&RawFormat> = formats
            .iter()
            .filter(|f| !has_video(f) && has_audio(f))
            .collect();
        let preferred = prefer_ext.and_then(|ext| {
            audio_only
                .iter()
                .filter(|f| f.ext.as_deref() == Some(ext))
                .max_by(|a, b| {
                    a.abr
                        .or(a.tbr)
                        .unwrap_or(0.0)
                        .total_cmp(&b.abr.or(b.tbr).unwrap_or(0.0))
                })
                .copied()
        });
        preferred.or_else(|| {
            audio_only.into_iter().max_by(|a, b| {
                a.abr
                    .or(a.tbr)
                    .unwrap_or(0.0)
                    .total_cmp(&b.abr.or(b.tbr).unwrap_or(0.0))
            })
        })
    };

    let mp4_audio = best_audio(Some("m4a"));
    let webm_audio = best_audio(Some("webm"));
    let best_mp4_audio = mp4_audio.and_then(|f| estimate_stream_bytes(f, duration_secs));
    let best_webm_audio = webm_audio.and_then(|f| estimate_stream_bytes(f, duration_secs));

    let max_height = formats
        .iter()
        .filter(|f| has_video(f))
        .filter_map(|f| f.height)
        .max()
        .unwrap_or(0);

    let mut buckets: Vec<(u32, &str)> = if max_height == 0 {
        RESOLUTION_BUCKETS.to_vec()
    } else {
        RESOLUTION_BUCKETS
            .iter()
            .copied()
            .filter(|(h, _)| *h <= max_height)
            .collect()
    };
    if buckets.is_empty() {
        let capped = max_height.max(360);
        buckets.push((capped, if capped <= 360 { "360p" } else { "480p" }));
    }

    let select_for_container = |target_h: u32,
                                prefer_ext: &str,
                                audio: Option<&RawFormat>|
     -> Option<(Option<String>, Option<u64>)> {
        let candidates: Vec<&RawFormat> = formats
            .iter()
            .filter(|f| has_video(f) && (f.height.is_some_and(|h| h <= target_h) || max_height == 0))
            .collect();
        let at_top_height: Vec<&RawFormat> = if max_height > 0 {
            let max_candidate_h = candidates.iter().filter_map(|f| f.height).max()?;
            candidates
                .into_iter()
                .filter(|f| f.height == Some(max_candidate_h))
                .collect()
        } else {
            candidates
        };
        let has_reported_size = |f: &&RawFormat| {
            f.filesize.is_some_and(|n| n > 0) || f.filesize_approx.is_some_and(|n| n > 0)
        };
        let rank_format = |a: &&RawFormat, b: &&RawFormat| {
            has_reported_size(a)
                .cmp(&has_reported_size(b))
                .then_with(|| {
                    a.tbr
                        .or(a.vbr)
                        .unwrap_or(0.0)
                        .total_cmp(&b.tbr.or(b.vbr).unwrap_or(0.0))
                })
        };
        let chosen = at_top_height
            .iter()
            .filter(|f| f.ext.as_deref() == Some(prefer_ext) && (!has_audio(f) || f.vcodec.is_none()))
            .max_by(|a, b| rank_format(a, b))
            .copied()
            .or_else(|| {
                at_top_height
                    .iter()
                    .filter(|f| !has_audio(f))
                    .max_by(|a, b| rank_format(a, b))
                    .copied()
            })
            .or_else(|| at_top_height.into_iter().max_by(|a, b| rank_format(&a, &b)))?;
        let base = estimate_stream_bytes(chosen, duration_secs);
        let video_id = chosen.format_id.clone();
        if has_audio(&chosen) {
            Some((video_id, base))
        } else {
            let audio_id = audio.and_then(|a| a.format_id.as_ref());
            let selector = video_id.zip(audio_id).map(|(v, a)| format!("{v}+{a}"));
            let size = base
                .zip(audio.and_then(|a| estimate_stream_bytes(a, duration_secs)))
                .map(|(v, a)| v.saturating_add(a));
            Some((selector, size))
        }
    };

    let video_options = buckets
        .into_iter()
        .map(|(height, label)| {
            let (mp4_selector, mp4_bytes) =
                select_for_container(height, "mp4", mp4_audio).unwrap_or_default();
            let (webm_selector, webm_bytes) =
                select_for_container(height, "webm", webm_audio).unwrap_or_default();
            YouTubeVideoOption {
                height,
                label: label.into(),
                mp4_selector,
                mp4_bytes,
                webm_selector,
                webm_bytes,
            }
        })
        .collect();

    let dur_u64 = duration_secs
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| d.round() as u64);

    let fallback_audio = best_audio(None);
    let fallback_audio_bytes = fallback_audio.and_then(|f| estimate_stream_bytes(f, duration_secs));
    let mp4_audio_id = mp4_audio.or(fallback_audio).and_then(|f| f.format_id.clone());
    let webm_audio_id = webm_audio.or(fallback_audio).and_then(|f| f.format_id.clone());
    let mp4_transfer = best_mp4_audio.or(fallback_audio_bytes);
    let webm_transfer = best_webm_audio.or(fallback_audio_bytes);

    let audio_options = vec![
        YouTubeAudioOption {
            format: "mp3".to_string(),
            selector: mp4_audio_id.clone(),
            transfer_bytes: mp4_transfer,
            label: "MP3".to_string(),
            quality: "320 kbps".to_string(),
            estimated_bytes: dur_u64.map(|d| d * 320_000 / 8).or(mp4_transfer),
        },
        YouTubeAudioOption {
            format: "m4a".to_string(),
            selector: mp4_audio_id.clone(),
            transfer_bytes: mp4_transfer,
            label: "M4A".to_string(),
            quality: "AAC High".to_string(),
            estimated_bytes: mp4_transfer.or_else(|| dur_u64.map(|d| d * 192_000 / 8)),
        },
        YouTubeAudioOption {
            format: "opus".to_string(),
            selector: webm_audio_id,
            transfer_bytes: webm_transfer,
            label: "OPUS".to_string(),
            quality: "Original".to_string(),
            estimated_bytes: webm_transfer.or_else(|| dur_u64.map(|d| d * 160_000 / 8)),
        },
        YouTubeAudioOption {
            format: "wav".to_string(),
            selector: mp4_audio_id,
            transfer_bytes: mp4_transfer,
            label: "WAV".to_string(),
            quality: "Lossless PCM".to_string(),
            estimated_bytes: dur_u64.map(|d| d * 176_400),
        },
    ];

    (video_options, audio_options, has_media)
}

struct ParsedProbeBundle {
    probe: YouTubeProbe,
    thumb_url: Option<String>,
    specs: HashMap<String, StreamSpec>,
    has_media: bool,
}

fn parse_ytdlp_json_detailed(
    url: &str,
    json_bytes: &[u8],
    default_output_dir: String,
) -> Result<ParsedProbeBundle> {
    let raw: RawProbe =
        serde_json::from_slice(json_bytes).context("Could not read media metadata.")?;
    let (is_youtube, site_name, site_domain) = extract_site_branding(
        url,
        raw.webpage_url.as_deref(),
        raw.extractor_key.as_deref(),
    );
    let default_title = if is_youtube {
        "YouTube Video".to_string()
    } else if site_name.is_empty() {
        "Media Download".to_string()
    } else {
        format!("{site_name} Video")
    };
    let title = raw
        .title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_title);
    let uploader = raw
        .uploader
        .or(raw.channel)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let duration_seconds = raw
        .duration
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| d.round() as u64);
    let duration_text = format_duration(raw.duration, raw.duration_string.as_deref());
    let mut formats = raw.formats.unwrap_or_default();
    formats.retain(|f| {
        f.has_drm.as_bool() != Some(true)
            && f.vcodec.as_deref() != Some("images")
            && f.ext.as_deref() != Some("mhtml")
            && !matches!(
                f.ext.as_deref().map(|s| s.to_ascii_lowercase()).as_deref(),
                Some("html" | "htm" | "xhtml" | "pdf" | "zip" | "exe" | "msi" | "rar" | "7z" | "bin")
            )
    });

    let mut specs = HashMap::new();
    for f in &formats {
        if let (Some(fid), Some(furl)) = (&f.format_id, &f.url) {
            if !fid.is_empty() && (furl.starts_with("http://") || furl.starts_with("https://")) {
                specs.insert(
                    fid.clone(),
                    StreamSpec {
                        format_id: fid.clone(),
                        url: furl.clone(),
                        protocol: f.protocol.clone(),
                        ext: f.ext.clone(),
                        vcodec: f.vcodec.clone(),
                        acodec: f.acodec.clone(),
                        headers: merge_http_headers(
                            raw.http_headers.as_ref(),
                            f.http_headers.as_ref(),
                        ),
                        filesize: f.filesize,
                        filesize_approx: f.filesize_approx,
                    },
                );
            }
        }
    }

    let (video_options, audio_options, has_media) = build_probe_options(&formats, raw.duration);
    let thumb_url = raw
        .thumbnail
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .or_else(|| {
            raw.thumbnails?
                .into_iter()
                .rev()
                .filter_map(|t| t.url)
                .find(|u| u.starts_with("https://") || u.starts_with("http://"))
        });

    Ok(ParsedProbeBundle {
        probe: YouTubeProbe {
            url: url.to_string(),
            title,
            uploader,
            duration_seconds,
            duration_text,
            thumbnail_data_url: None,
            default_output_dir,
            is_youtube,
            site_name,
            site_domain,
            video_options,
            audio_options,
        },
        thumb_url,
        specs,
        has_media,
    })
}

#[cfg(test)]
fn parse_ytdlp_json(
    url: &str,
    json_bytes: &[u8],
    default_output_dir: String,
) -> Result<(YouTubeProbe, Option<String>)> {
    let parsed = parse_ytdlp_json_detailed(url, json_bytes, default_output_dir)?;
    Ok((parsed.probe, parsed.thumb_url))
}

async fn fetch_thumbnail_data_url(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return None;
    }
    let client = reqwest::Client::builder()
        .timeout(THUMB_TIMEOUT)
        .build()
        .ok()?;
    let mut response = client
        .get(parsed)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| ct.split(';').next())
        .map(str::trim)
        .unwrap_or("image/jpeg")
        .to_string();
    if !mime.starts_with("image/") {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > MAX_THUMB_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return None;
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{encoded}"))
}

async fn read_pipe_capped(pipe: Option<impl tokio::io::AsyncRead + Unpin>, cap: usize) -> Vec<u8> {
    let Some(mut reader) = pipe else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < cap {
                    let take = (cap - out.len()).min(n);
                    out.extend_from_slice(&buf[..take]);
                }
            }
        }
    }
    out
}

fn is_no_media_fallback(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("unsupported url")
        || lower.contains("no video formats")
        || lower.contains("no formats found")
        || lower.contains("no suitable extractor")
        || lower.contains("unable to extract")
        || lower.contains("did not find any")
        || lower.contains("requested format is not available")
}

async fn probe_media_internal(
    app: &AppHandle,
    url: &str,
    allow_fallback: bool,
) -> Result<MediaProbeOutcome, String> {
    let normalized = normalize_media_url(url).map_err(|e| format!("{e:#}"))?;
    if allow_fallback && !is_youtube_url(&normalized) && should_bypass_media_probe(&normalized) {
        return Ok(MediaProbeOutcome::Fallback { url: normalized });
    }
    let state = app.state::<YoutubeState>();
    let (mut cancel, _guard) = state.register(0)?;
    let ytdlp = ensure_sidecar(app, "yt-dlp", &mut cancel)
        .await
        .map_err(|e| e.to_string())?;
    let default_dir = crate::space::configured_save_dir(app, &app.state::<Engine>().db)
        .await
        .to_string_lossy()
        .into_owned();

    let mut cmd = spawn_hidden_command(&ytdlp);
    apply_js_runtime(&mut cmd);
    cmd.args(build_probe_args(&normalized));
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            YouTubeError::EngineMissing("yt-dlp".to_string()).to_string()
        } else {
            format!("Failed to start yt-dlp: {e}")
        }
    })?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (stdout_bytes, stderr_bytes, status_res) = tokio::select! {
        _ = cancel.changed() => {
            terminate_and_reap_child(&mut child).await;
            return Err("SignalField is closing.".into());
        }
        result = tokio::time::timeout(PROBE_TIMEOUT, async {
            tokio::join!(
                read_pipe_capped(stdout, 16 * 1024 * 1024),
                read_pipe_capped(stderr, MAX_STDERR_BYTES),
                child.wait(),
            )
        }) => match result {
            Ok(res) => res,
            Err(_) => {
                terminate_and_reap_child(&mut child).await;
                if allow_fallback && !is_youtube_url(&normalized) {
                    return Ok(MediaProbeOutcome::Fallback { url: normalized });
                }
                return Err(YouTubeError::TimedOut.to_string());
            }
        },
    };

    let status = status_res.map_err(|e| format!("Could not read yt-dlp output: {e}"))?;
    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr_bytes);
        if allow_fallback && !is_youtube_url(&normalized) {
            let err = classify_ytdlp_error(&stderr_text);
            if is_no_media_fallback(&stderr_text)
                || matches!(err, YouTubeError::CommandFailed(_) | YouTubeError::RateLimited403)
            {
                return Ok(MediaProbeOutcome::Fallback { url: normalized });
            }
        }
        return Err(classify_ytdlp_error(&stderr_text).to_string());
    }

    let parsed = match parse_ytdlp_json_detailed(&normalized, &stdout_bytes, default_dir) {
        Ok(p) => p,
        Err(err) => {
            if allow_fallback && !is_youtube_url(&normalized) {
                return Ok(MediaProbeOutcome::Fallback { url: normalized });
            }
            return Err(format!("{err:#}"));
        }
    };

    if !parsed.has_media && allow_fallback && !is_youtube_url(&normalized) {
        return Ok(MediaProbeOutcome::Fallback { url: normalized });
    }

    let mut probe = parsed.probe;
    state.cache_probe(
        &normalized,
        CachedProbe {
            specs: parsed.specs,
            is_youtube: probe.is_youtube,
            site_name: probe.site_name.clone(),
            site_domain: probe.site_domain.clone(),
            cached_at: Instant::now(),
        },
    );

    if let Some(turl) = parsed.thumb_url {
        probe.thumbnail_data_url = tokio::select! {
            image = fetch_thumbnail_data_url(&turl) => image,
            _ = cancel.changed() => return Err("SignalField is closing.".into()),
        };
    }
    Ok(MediaProbeOutcome::Media {
        probe: Box::new(probe),
    })
}

#[tauri::command]
pub async fn probe_youtube_media(app: AppHandle, url: String) -> Result<YouTubeProbe, String> {
    match probe_media_internal(&app, &url, false).await? {
        MediaProbeOutcome::Media { probe } => Ok(*probe),
        MediaProbeOutcome::Fallback { .. } => {
            Err("No downloadable video or audio streams found on this page.".into())
        }
    }
}

#[tauri::command]
pub async fn probe_media_url(app: AppHandle, url: String) -> Result<MediaProbeOutcome, String> {
    probe_media_internal(&app, &url, true).await
}

fn sanitize_filename(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| {
            if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control()
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches([' ', '.']).to_string();
    let base = if trimmed.is_empty() {
        "YouTube Download".to_string()
    } else {
        trimmed
    };
    let stem: String = base.chars().take(120).collect();
    stem.trim_matches([' ', '.']).to_string()
}

fn parse_size_token(token: &str) -> Option<u64> {
    let trimmed = token.trim().trim_start_matches('~').trim();
    if let Ok(bytes) = trimmed.parse::<u64>() {
        return Some(bytes);
    }
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    if split == 0 {
        return None;
    }
    let number: f64 = trimmed[..split].parse().ok()?;
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    let unit = trimmed[split..].trim();
    let factor: f64 = match unit {
        "" | "B" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "KB" | "kB" => 1000.0,
        "MB" => 1_000_000.0,
        "GB" => 1_000_000_000.0,
        "TB" => 1_000_000_000_000.0,
        _ => return None,
    };
    Some((number * factor).round() as u64)
}

fn parse_ytdlp_progress_line(line: &str) -> ParsedLine {
    let line = line.trim();
    if let Some(payload) = line.strip_prefix("SF_PROG:") {
        let mut fields = payload.splitn(7, '|');
        let finished = match fields.next() {
            Some("downloading") => false,
            Some("finished") => true,
            _ => return ParsedLine::Other,
        };
        let mut bytes = || fields.next().and_then(parse_size_token);
        let downloaded = bytes();
        let total = bytes();
        let estimate = bytes();
        let stream = fields
            .nth(2)
            .filter(|s| !matches!(*s, "" | "NA" | "None"))
            .map(str::to_owned);
        return ParsedLine::SfProg(SfProgKind::Download {
            finished,
            downloaded,
            total,
            estimate,
            stream,
        });
    }
    if let Some(payload) = line.strip_prefix("SF_POST:") {
        if let Some((status, name)) = payload.split_once('|') {
            if matches!(
                name.trim_start_matches("FFmpeg"),
                "Merger" | "ExtractAudio" | "VideoRemuxer" | "VideoConvertor"
            ) || name.starts_with("Fixup")
            {
                return ParsedLine::SfProg(SfProgKind::PostProcess {
                    finished: status == "finished",
                });
            }
        }
    }
    if [
        "[Merger]",
        "[ExtractAudio]",
        "[VideoRemuxer]",
        "[VideoConvertor]",
        "[Fixup",
    ]
    .iter()
    .any(|p| line.starts_with(p))
    {
        return ParsedLine::PostProcessing;
    }
    ParsedLine::Other
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadStage {
    Video,
    Audio,
    Muxing,
}

#[derive(Debug)]
struct ProgressNormalizer {
    stage: DownloadStage,
    combined_total: u64,
    completed_streams_bytes: u64,
    current_stream_bytes: u64,
    finished_stream: Option<String>,
    between_streams: bool,
    percent: f64,
}

impl ProgressNormalizer {
    fn new(video: bool, probed_total: u64) -> Self {
        Self {
            stage: if video {
                DownloadStage::Video
            } else {
                DownloadStage::Audio
            },
            combined_total: probed_total,
            completed_streams_bytes: 0,
            current_stream_bytes: 0,
            finished_stream: None,
            between_streams: false,
            percent: 0.0,
        }
    }

    fn received(&self) -> u64 {
        self.completed_streams_bytes
            .saturating_add(self.current_stream_bytes)
    }

    fn apply(&mut self, parsed: &ParsedLine) -> Option<()> {
        match parsed {
            ParsedLine::SfProg(SfProgKind::Download {
                finished,
                downloaded,
                total,
                estimate,
                stream,
            }) => {
                if self.between_streams {
                    if (stream.is_some() && stream == &self.finished_stream)
                        || (stream.is_none() && *finished)
                    {
                        return None;
                    }
                    self.between_streams = false;
                    self.stage = DownloadStage::Audio;
                }
                if let Some(bytes) = downloaded {
                    self.current_stream_bytes = self.current_stream_bytes.max(*bytes);
                }
                // A fragment estimate must never replace the probed combined transfer size.
                let verified = total.filter(|&t| t > 0 && t >= self.current_stream_bytes);
                let first_estimate = self.combined_total == 0 && verified.is_none();
                if let Some(t) = verified {
                    self.combined_total = self
                        .combined_total
                        .max(self.completed_streams_bytes.saturating_add(t));
                } else if first_estimate {
                    if let Some(t) =
                        estimate.filter(|&t| t >= 1_000_000 && t >= self.current_stream_bytes)
                    {
                        self.combined_total = self.completed_streams_bytes.saturating_add(t);
                    }
                }
                self.percent = if self.combined_total == 0 {
                    0.0
                } else {
                    (95.0 * self.received() as f64 / self.combined_total as f64).min(95.0)
                };
                if first_estimate {
                    self.percent = self.percent.min(2.0);
                }
                if *finished {
                    self.completed_streams_bytes = self.received();
                    self.current_stream_bytes = 0;
                    self.finished_stream.clone_from(stream);
                    self.between_streams = true;
                }
            }
            ParsedLine::PostProcessing | ParsedLine::SfProg(SfProgKind::PostProcess { .. }) => {
                self.stage = DownloadStage::Muxing;
                let finished = matches!(
                    parsed,
                    ParsedLine::SfProg(SfProgKind::PostProcess { finished: true })
                );
                self.percent = self.percent.max(if finished { 99.0 } else { 95.0 });
            }
            ParsedLine::Other => return None,
        }
        Some(())
    }
}

async fn pick_unique_destination(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    owner: i64,
    folder: &Path,
    stem: &str,
    ext: &str,
) -> Result<(String, PathBuf)> {
    let base_stem = sanitize_filename(stem);
    for idx in 0..500u32 {
        let display_name = if idx == 0 {
            format!("{base_stem}.{ext}")
        } else {
            format!("{base_stem} ({idx}).{ext}")
        };
        let dest = folder.join(&display_name);
        match std::fs::symlink_metadata(&dest) {
            Ok(_) => continue,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        let dest_str = dest.to_str().context("Unsupported output folder path")?;
        let exists_in_db: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM downloads WHERE destination_path=? AND id<>?)",
        )
        .bind(dest_str)
        .bind(owner)
        .fetch_one(&mut **tx)
        .await?;
        if !exists_in_db {
            return Ok((display_name, dest));
        }
    }
    bail!("Could not allocate an unused output filename.")
}

// Both paths are on the same volume. Never replace a file created since enqueue.
#[cfg(windows)]
fn publish_file(src: &Path, dest: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileW(existing: *const u16, new: *const u16) -> i32;
    }
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let (src, dest) = (wide(src), wide(dest));
    if unsafe { MoveFileW(src.as_ptr(), dest.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn publish_file(src: &Path, dest: &Path) -> std::io::Result<()> {
    // Atomic, exclusive publication. Cleanup unlinks the staging name afterwards.
    std::fs::hard_link(src, dest)
}

async fn finish_download(
    db: &sqlx::SqlitePool,
    id: i64,
    staged: &Path,
    folder: &Path,
    title: &str,
    ext: &str,
    received: i64,
) -> Result<()> {
    let metadata = tokio::fs::symlink_metadata(staged)
        .await
        .context("The media tool did not produce the selected output format")?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() > 0,
        "Media conversion produced an empty or invalid file."
    );
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let now = now_ms();
    update_youtube_db_sizes(&mut tx, id, received, received, now).await?;
    loop {
        let (name, path) = pick_unique_destination(&mut tx, id, folder, title, ext).await?;
        sqlx::query("UPDATE downloads SET display_name=?,destination_path=?,status='completed',error=NULL,updated_ms=? WHERE id=?")
            .bind(name).bind(path.to_str().context("Invalid output filename")?).bind(now).bind(id)
            .execute(&mut *tx).await?;
        match publish_file(staged, &path) {
            Ok(()) => break,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn cleanup_youtube_temp_files(staging_dir: &Path) -> std::io::Result<()> {
    for attempt in 0..4 {
        match tokio::fs::remove_dir_all(staging_dir).await {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) if attempt == 3 => return Err(err),
            Err(_) => tokio::time::sleep(Duration::from_millis(75)).await,
        }
    }
    unreachable!()
}

async fn update_youtube_db_sizes(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: i64,
    total: i64,
    downloaded: i64,
    now: i64,
) -> Result<()> {
    let (old_total, old_end): (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT d.total_bytes, (SELECT MAX(end_byte) FROM chunks WHERE download_id=d.id) FROM downloads d WHERE d.id=?",
    ).bind(id).fetch_one(&mut **tx).await?;
    // Keep unknown totals NULL; the open-ended chunk can still store exact bytes.
    if total == 0 || downloaded > total {
        sqlx::query("UPDATE downloads SET total_bytes=NULL,updated_ms=? WHERE id=?")
            .bind(now)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE chunks SET next_byte=?,end_byte=? WHERE download_id=?")
            .bind(downloaded)
            .bind(i64::MAX)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        return Ok(());
    }
    let safe_total = total;
    let safe_next = downloaded;
    if old_total.is_none() || old_end.is_some_and(|e| safe_total < e) {
        sqlx::query("UPDATE chunks SET start_byte=0, end_byte=?, next_byte=? WHERE download_id=?")
            .bind(safe_total)
            .bind(safe_next)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE downloads SET total_bytes=?, updated_ms=? WHERE id=?")
            .bind(safe_total)
            .bind(now)
            .bind(id)
            .execute(&mut **tx)
            .await?;
    } else {
        sqlx::query("UPDATE downloads SET total_bytes=?, updated_ms=? WHERE id=?")
            .bind(safe_total)
            .bind(now)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE chunks SET start_byte=0, end_byte=?, next_byte=? WHERE download_id=?")
            .bind(safe_total)
            .bind(safe_next)
            .bind(id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn sync_youtube_db_progress(
    db: &sqlx::SqlitePool,
    id: i64,
    downloaded: i64,
    total: i64,
) -> Result<()> {
    let mut tx = db.begin().await?;
    update_youtube_db_sizes(&mut tx, id, total, downloaded, now_ms()).await?;
    tx.commit().await?;
    Ok(())
}

async fn clear_staging_contents(staging_dir: &Path) -> std::io::Result<()> {
    let mut entries = match tokio::fs::read_dir(staging_dir).await {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return tokio::fs::create_dir_all(staging_dir).await;
        }
        Err(err) => return Err(err),
    };
    while let Some(entry) = entries.next_entry().await? {
        let p = entry.path();
        if p.is_dir() {
            tokio::fs::remove_dir_all(&p).await?;
        } else {
            tokio::fs::remove_file(&p).await?;
        }
    }
    Ok(())
}

enum YtdlpAttemptOutcome {
    Finished { received: u64 },
    Cancelled,
    RetryIpv4,
    Failed(String, u64, u64),
}

pub(crate) struct MediaJobSpec {
    pub id: i64,
    pub url: String,
    pub is_video: bool,
    pub resolution: u32,
    pub format: String,
    pub folder: PathBuf,
    pub stem_clean: String,
    pub staging_dir: PathBuf,
    pub staging_stem: String,
    pub selector: Option<String>,
    pub total_est: u64,
    pub parallel_plan: Option<AccelPlan>,
    pub ytdlp_bin: PathBuf,
    pub ffmpeg_bin: PathBuf,
    pub stall_policy: StallPolicy,
}

pub(crate) enum MediaJobResult {
    Completed(u64),
    Cancelled,
    Failed(String),
}

async fn reset_for_replacement_attempt(
    id: i64,
    engine: &Engine,
    state: &YoutubeState,
    staging_dir: &Path,
    total_est: u64,
    meter: &Arc<std::sync::Mutex<RateMeter>>,
    emit_change: &(dyn Fn(i64) + Send + Sync),
) {
    let _ = clear_staging_contents(staging_dir).await;
    meter.lock().unwrap().reset(Instant::now());
    state.set_progress(
        id,
        QueueProgress {
            percent: 0.0,
            received: 0,
            total: (total_est > 0).then_some(total_est),
            eta_secs: None,
            muxing: false,
            retrying: true,
        },
    );
    let _ = sync_youtube_db_progress(&engine.db, id, 0, total_est as i64).await;
    emit_change(id);
}

#[allow(clippy::too_many_arguments)]
async fn run_ytdlp_attempt(
    spec: &MediaJobSpec,
    engine: &Engine,
    state: &YoutubeState,
    meter: &Arc<std::sync::Mutex<RateMeter>>,
    force_ipv4: bool,
    allow_ipv4_retry: bool,
    cancel_rx: &mut watch::Receiver<bool>,
    emit_change: &(dyn Fn(i64) + Send + Sync),
) -> YtdlpAttemptOutcome {
    let template = format!("{}.%(ext)s", spec.staging_stem);
    let mut cmd = spawn_hidden_command(&spec.ytdlp_bin);
    cmd.current_dir(&spec.staging_dir);
    apply_js_runtime(&mut cmd);
    cmd.args(build_download_args_with_opts(
        &spec.url,
        &spec.ffmpeg_bin,
        spec.is_video,
        spec.resolution,
        &spec.format,
        &template,
        spec.selector.as_deref(),
        force_ipv4,
    ));

    let started = Instant::now();
    (engine.telemetry_sink)(&Snapshot {
        id: spec.id,
        protocol: if force_ipv4 {
            "yt-dlp (IPv4) / ffmpeg"
        } else {
            "yt-dlp / ffmpeg"
        },
        ips: 1,
        active: 1,
        stolen: 0,
        recycled: 0,
        depth: 1,
        received: 0,
        elapsed_ms: 1,
    });

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            let msg = if err.kind() == std::io::ErrorKind::NotFound {
                YouTubeError::EngineMissing("yt-dlp".to_string()).to_string()
            } else {
                format!("Could not start yt-dlp: {err}")
            };
            return YtdlpAttemptOutcome::Failed(msg, 0, spec.total_est);
        }
    };

    let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
    let mut stderr = BufReader::new(child.stderr.take().expect("piped stderr")).lines();
    let (mut out_open, mut err_open) = (true, true);
    let mut diagnostic = String::new();
    let mut progress = ProgressNormalizer::new(spec.is_video, spec.total_est);
    let mut heartbeat = tokio::time::interval(Duration::from_millis(300));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = false;
    let mut last_progress_at = started;
    let mut last_bytes = 0u64;
    let mut rate_window_at = started;
    let mut rate_window_bytes = 0u64;

    loop {
        if *cancel_rx.borrow() {
            terminate_and_reap_child(&mut child).await;
            return YtdlpAttemptOutcome::Cancelled;
        }
        tokio::select! {
            biased;
            _ = async {
                loop {
                    if *cancel_rx.borrow() {
                        break;
                    }
                    if cancel_rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            } => {
                terminate_and_reap_child(&mut child).await;
                return YtdlpAttemptOutcome::Cancelled;
            }
            status = child.wait(), if !out_open && !err_open => {
                let status = match status {
                    Ok(s) => s,
                    Err(e) => {
                        return YtdlpAttemptOutcome::Failed(
                            format!("Could not wait for yt-dlp: {e}"),
                            progress.received(),
                            progress.combined_total,
                        );
                    }
                };
                if !status.success() {
                    return YtdlpAttemptOutcome::Failed(
                        classify_ytdlp_error(&diagnostic).to_string(),
                        progress.received(),
                        progress.combined_total,
                    );
                }
                return YtdlpAttemptOutcome::Finished {
                    received: progress.received(),
                };
            }
            _ = heartbeat.tick() => {
                let rec = progress.received();
                let now = Instant::now();
                if rec > last_bytes {
                    last_progress_at = now;
                    last_bytes = rec;
                }
                let display = meter.lock().unwrap().sample(now, &progress);
                state.set_progress(spec.id, display);
                if dirty {
                    let _ = sync_youtube_db_progress(
                        &engine.db,
                        spec.id,
                        i64::try_from(rec).unwrap_or(i64::MAX),
                        i64::try_from(progress.combined_total).unwrap_or(0),
                    )
                    .await;
                    emit_change(spec.id);
                    dirty = false;
                }
                (engine.telemetry_sink)(&Snapshot {
                    id: spec.id,
                    protocol: if progress.stage == DownloadStage::Muxing {
                        "ffmpeg mux"
                    } else if force_ipv4 {
                        "yt-dlp (IPv4) / ffmpeg"
                    } else {
                        "yt-dlp / ffmpeg"
                    },
                    ips: 1,
                    active: 1,
                    stolen: 0,
                    recycled: 0,
                    depth: 1,
                    received: rec,
                    elapsed_ms: started.elapsed().as_millis().max(1) as u64,
                });

                let uncapped = engine.speed.load(Ordering::Relaxed) == 0;
                if allow_ipv4_retry
                    && !force_ipv4
                    && uncapped
                    && progress.stage != DownloadStage::Muxing
                    && started.elapsed() >= spec.stall_policy.startup_grace
                {
                    let stalled = last_progress_at.elapsed() >= spec.stall_policy.stall_timeout;
                    let remaining = progress.combined_total.saturating_sub(rec);
                    let low_rate = if rate_window_at.elapsed() >= spec.stall_policy.stall_timeout {
                        let secs = rate_window_at.elapsed().as_secs_f64().max(0.1);
                        let bps = rec.saturating_sub(rate_window_bytes) as f64 / secs;
                        rate_window_at = now;
                        rate_window_bytes = rec;
                        bps < spec.stall_policy.low_rate_bps as f64
                            && (progress.combined_total == 0 || remaining > 1_000_000)
                    } else {
                        false
                    };
                    if stalled || low_rate {
                        terminate_and_reap_child(&mut child).await;
                        return YtdlpAttemptOutcome::RetryIpv4;
                    }
                }
            }
            line = stdout.next_line(), if out_open => match line {
                Ok(Some(line)) => {
                    dirty |= progress.apply(&parse_ytdlp_progress_line(&line)).is_some();
                }
                Ok(None) | Err(_) => out_open = false,
            },
            line = stderr.next_line(), if err_open => match line {
                Ok(Some(line)) => {
                    let parsed = parse_ytdlp_progress_line(&line);
                    if parsed == ParsedLine::Other {
                        if diagnostic.len() + line.len() >= MAX_STDERR_BYTES {
                            diagnostic.clear();
                        }
                        diagnostic.extend(line.chars().take(MAX_STDERR_BYTES / 4));
                        diagnostic.push('\n');
                    } else {
                        dirty |= progress.apply(&parsed).is_some();
                    }
                }
                Ok(None) | Err(_) => err_open = false,
            },
        }
    }
}

pub(crate) async fn execute_media_job(
    spec: &MediaJobSpec,
    engine: &Engine,
    state: &YoutubeState,
    mut cancel_rx: watch::Receiver<bool>,
    emit_change: Arc<dyn Fn(i64) + Send + Sync>,
) -> MediaJobResult {
    let meter = Arc::new(std::sync::Mutex::new(RateMeter {
        at: Instant::now(),
        bytes: 0,
        smoothed: 0.0,
    }));
    let staged_output = spec
        .staging_dir
        .join(format!("{}.{}", spec.staging_stem, spec.format));
    let mut force_ytdlp_ipv4 = false;
    let mut use_ytdlp = spec.parallel_plan.is_none();

    if let Some(plan) = &spec.parallel_plan {
        let initial_combined = spec.total_est.max(plan.combined_known_bytes());
        let is_dual = matches!(plan, AccelPlan::VideoDual { .. });
        let mut try_ipv4 = false;
        loop {
            let counters = Arc::new(AccelCounters::default());
            let counters_tick = counters.clone();
            let state_tick = state.clone_handle();
            let meter_tick = meter.clone();
            let job_id = spec.id;
            let emit_tick = emit_change.clone();

            let outcome = try_parallel_media_download(
                spec.id,
                engine,
                plan,
                &spec.ffmpeg_bin,
                &spec.staging_dir,
                &staged_output,
                try_ipv4,
                spec.stall_policy,
                counters,
                cancel_rx.clone(),
                move |rec, comb, muxing| {
                    let pct = counters_tick.percent(initial_combined, is_dual);
                    let display = meter_tick
                        .lock()
                        .unwrap()
                        .sample_raw(Instant::now(), rec, comb, pct, muxing, false);
                    state_tick.set_progress(job_id, display);
                    emit_tick(job_id);
                },
            )
            .await;

            match outcome {
                ParallelOutcome::Completed {
                    staged_path,
                    received_bytes,
                    ..
                } => {
                    let final_bytes = i64::try_from(received_bytes).unwrap_or(i64::MAX);
                    return match finish_download(
                        &engine.db,
                        spec.id,
                        &staged_path,
                        &spec.folder,
                        &spec.stem_clean,
                        &spec.format,
                        final_bytes,
                    )
                    .await
                    {
                        Ok(()) => MediaJobResult::Completed(received_bytes),
                        Err(err) => MediaJobResult::Failed(err.to_string()),
                    };
                }
                ParallelOutcome::Cancelled => return MediaJobResult::Cancelled,
                ParallelOutcome::Fallback(sig) => {
                    reset_for_replacement_attempt(
                        spec.id,
                        engine,
                        state,
                        &spec.staging_dir,
                        spec.total_est,
                        &meter,
                        emit_change.as_ref(),
                    )
                    .await;
                    if sig.retry_ipv4 && !try_ipv4 {
                        try_ipv4 = true;
                        continue;
                    }
                    force_ytdlp_ipv4 = try_ipv4;
                    use_ytdlp = true;
                    break;
                }
            }
        }
    }

    if use_ytdlp {
        let mut tried_ipv4 = force_ytdlp_ipv4;
        loop {
            match run_ytdlp_attempt(
                spec,
                engine,
                state,
                &meter,
                tried_ipv4,
                !tried_ipv4,
                &mut cancel_rx,
                emit_change.as_ref(),
            )
            .await
            {
                YtdlpAttemptOutcome::Finished { received } => {
                    let final_bytes_u64 = if received > 0 {
                        received
                    } else {
                        tokio::fs::metadata(&staged_output)
                            .await
                            .map(|m| m.len())
                            .unwrap_or(0)
                    };
                    let final_bytes = i64::try_from(final_bytes_u64).unwrap_or(i64::MAX);
                    return match finish_download(
                        &engine.db,
                        spec.id,
                        &staged_output,
                        &spec.folder,
                        &spec.stem_clean,
                        &spec.format,
                        final_bytes,
                    )
                    .await
                    {
                        Ok(()) => MediaJobResult::Completed(final_bytes_u64),
                        Err(err) => MediaJobResult::Failed(err.to_string()),
                    };
                }
                YtdlpAttemptOutcome::Cancelled => return MediaJobResult::Cancelled,
                YtdlpAttemptOutcome::RetryIpv4 if !tried_ipv4 => {
                    tried_ipv4 = true;
                    reset_for_replacement_attempt(
                        spec.id,
                        engine,
                        state,
                        &spec.staging_dir,
                        spec.total_est,
                        &meter,
                        emit_change.as_ref(),
                    )
                    .await;
                    continue;
                }
                YtdlpAttemptOutcome::RetryIpv4 => {
                    return MediaJobResult::Failed("The media connection stalled.".into());
                }
                YtdlpAttemptOutcome::Failed(msg, received, total) => {
                    let _ = sync_youtube_db_progress(
                        &engine.db,
                        spec.id,
                        i64::try_from(received).unwrap_or(0),
                        i64::try_from(total).unwrap_or(0),
                    )
                    .await;
                    return MediaJobResult::Failed(msg);
                }
            }
        }
    }

    MediaJobResult::Cancelled
}

impl YoutubeState {
    pub(crate) fn clone_handle(&self) -> Self {
        Self {
            jobs: self.jobs.clone(),
        }
    }
}

#[tauri::command]
pub async fn enqueue_youtube_download(
    app: AppHandle,
    e: State<'_, Engine>,
    yt: State<'_, YoutubeState>,
    request: YouTubeDownloadRequest,
) -> Result<i64, String> {
    let url = normalize_media_url(&request.url).map_err(|err| format!("{err:#}"))?;
    let media_type = request.media_type.trim().to_ascii_lowercase();
    let format = request.format.trim().to_ascii_lowercase();

    let is_video = match media_type.as_str() {
        "video" => true,
        "audio" => false,
        _ => return Err("Unsupported media type.".into()),
    };
    if is_video {
        if !matches!(format.as_str(), "mp4" | "webm") {
            return Err("Select MP4 or WebM for video downloads.".into());
        }
        let res = request.resolution.unwrap_or(1080);
        if ![360, 480, 720, 1080, 1440, 2160].contains(&res) {
            return Err("Unsupported video resolution.".into());
        }
    } else if !matches!(format.as_str(), "mp3" | "m4a" | "opus" | "wav") {
        return Err("Select MP3, M4A, OPUS, or WAV for audio downloads.".into());
    }

    let selector = request.selector;
    if let Some(s) = &selector {
        if s.len() > 160
            || s.split('+').count() > (if is_video { 2 } else { 1 })
            || !s.split('+').all(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
        {
            return Err("Invalid media format. Refresh the video details.".into());
        }
    }
    let raw_folder = request.output_dir.trim();
    let folder_input = if raw_folder.is_empty() {
        crate::space::configured_save_dir(&app, &e.db).await
    } else {
        let p = PathBuf::from(raw_folder);
        if !p.is_absolute() {
            return Err("Choose an absolute destination folder.".into());
        }
        p
    };

    tokio::fs::create_dir_all(&folder_input)
        .await
        .map_err(|err| format!("Could not prepare destination folder: {err}"))?;
    let folder = tokio::fs::canonicalize(&folder_input)
        .await
        .map_err(|err| format!("Invalid destination folder: {err}"))?;

    crate::space::check(&folder, request.estimated_bytes)
        .await
        .map_err(|err| format!("{err:#}"))?;

    let (mut preflight_cancel, _preflight) = yt.register(0)?;
    let ytdlp = ensure_sidecar(&app, "yt-dlp", &mut preflight_cancel)
        .await
        .map_err(|err| err.to_string())?;
    let ffmpeg = ensure_sidecar(&app, "ffmpeg", &mut preflight_cancel)
        .await
        .map_err(|err| err.to_string())?;

    let cached = yt.cached_probe(&url);
    let (_is_yt, site_name, site_domain) = match &cached {
        Some(c) => (c.is_youtube, c.site_name.clone(), c.site_domain.clone()),
        None => extract_site_branding(&url, None, None),
    };
    let parallel_plan = cached.as_ref().and_then(|c| {
        choose_parallel_plan(is_video, &format, selector.as_deref(), &c.specs)
    });

    let fallback_title = if site_name.is_empty() {
        "Media Download".to_string()
    } else {
        format!("{site_name} Download")
    };
    let stem_title = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&fallback_title);
    let stem_clean = sanitize_filename(stem_title);
    let mut tx =
        e.db.begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|err| err.to_string())?;
    let id: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id),0)+1 FROM downloads")
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
    let (display_name, dest) = pick_unique_destination(&mut tx, id, &folder, &stem_clean, &format)
        .await
        .map_err(|err| format!("{err:#}"))?;
    let (cancel_rx, done_guard) = yt.register(id)?;
    let nonce: String = sqlx::query_scalar("SELECT lower(hex(randomblob(8)))")
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
    let staging_dir = folder.join(format!(".signalfield-yt-{id}-{nonce}"));
    let part = staging_dir.join("media.part");
    let total_est = request
        .transfer_bytes
        .or(if is_video {
            request.estimated_bytes
        } else {
            None
        })
        .filter(|&n| n > 0)
        .map(i64::try_from)
        .transpose()
        .map_err(|_| "Unsupported media size.")?;
    let created = now_ms();
    let category = if is_video { "Videos" } else { "Audio" };
    let site_domain_col = (!site_domain.is_empty()).then_some(site_domain.as_str());

    sqlx::query("INSERT INTO downloads(id,source_url,display_name,destination_path,part_path,total_bytes,accepts_ranges,etag,last_modified,connections,budget_bytes,created_ms,updated_ms,category,replace_stamp,connection_mode,expected_hash,open_ended,auto_connections,site_domain) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)")
        .bind(id)
        .bind(&url)
        .bind(&display_name)
        .bind(dest.to_str().ok_or("Invalid destination path")?)
        .bind(part.to_str().ok_or("Invalid staging path")?)
        .bind(total_est)
        .bind(parallel_plan.is_some())
        .bind(Option::<String>::None)
        .bind(Option::<String>::None)
        .bind(if parallel_plan.is_some() { 8i64 } else { 4i64 })
        .bind(Option::<i64>::None)
        .bind(created)
        .bind(created)
        .bind(category)
        .bind(Option::<String>::None)
        .bind(if parallel_plan.is_some() { "verified" } else { "single" })
        .bind("")
        .bind(total_est.is_none())
        .bind(false)
        .bind(site_domain_col)
        .execute(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;

    let initial_chunk_end = total_est.unwrap_or(i64::MAX);
    sqlx::query("INSERT INTO chunks(download_id,start_byte,next_byte,end_byte) VALUES(?,0,0,?)")
        .bind(id)
        .bind(initial_chunk_end)
        .execute(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;

    sqlx::query("UPDATE downloads SET status='active',error=NULL,updated_ms=? WHERE id=?")
        .bind(created)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
    tx.commit().await.map_err(|err| err.to_string())?;

    if let Err(err) = tokio::fs::create_dir(&staging_dir).await {
        let _ =
            sqlx::query("UPDATE downloads SET status='failed', error=?, updated_ms=? WHERE id=?")
                .bind(err.to_string())
                .bind(now_ms())
                .bind(id)
                .execute(&e.db)
                .await;
        return Err(err.to_string());
    }

    if folder_input.is_absolute() {
        crate::space::set_configured_save_dir(&app, &e.db, &folder_input).await;
    }
    let _ = app.emit("dashboard-changed", id);

    let spec = MediaJobSpec {
        id,
        url,
        is_video,
        resolution: request.resolution.unwrap_or(1080),
        format,
        folder,
        stem_clean,
        staging_dir,
        staging_stem: format!("sf_media_{id}"),
        selector,
        total_est: total_est.unwrap_or(0).max(0) as u64,
        parallel_plan,
        ytdlp_bin: ytdlp,
        ffmpeg_bin: ffmpeg,
        stall_policy: StallPolicy::default(),
    };
    let engine = e.inner().clone();
    let app_handle = app.clone();

    tokio::spawn(async move {
        let _done_guard = done_guard;
        let state = app_handle.state::<YoutubeState>().clone_handle();
        let emit_app = app_handle.clone();
        let emit_change: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(move |dl_id| {
            let _ = emit_app.emit("dashboard-changed", dl_id);
        });

        let started = Instant::now();
        let outcome = execute_media_job(&spec, &engine, &state, cancel_rx, emit_change).await;

        let cleanup = cleanup_youtube_temp_files(&spec.staging_dir).await;
        if let Err(err) = &cleanup {
            eprintln!("Media staging cleanup failed for job {}: {err}", spec.id);
        }

        let final_received = match &outcome {
            MediaJobResult::Completed(n) => *n,
            _ => 0,
        };
        (engine.telemetry_sink)(&Snapshot {
            id: spec.id,
            protocol: if spec.parallel_plan.is_some() {
                "HTTP multi-stream"
            } else {
                "yt-dlp / ffmpeg"
            },
            ips: 1,
            active: 0,
            stolen: 0,
            recycled: 0,
            depth: 0,
            received: final_received,
            elapsed_ms: started.elapsed().as_millis().max(1) as u64,
        });

        match outcome {
            MediaJobResult::Completed(_) => {
                engine.completion_ready.notify_one();
            }
            MediaJobResult::Cancelled => {
                let _ =
                    sync_youtube_db_progress(&engine.db, spec.id, 0, spec.total_est as i64).await;
                let _ = sqlx::query("UPDATE downloads SET status='paused',updated_ms=? WHERE id=?")
                    .bind(now_ms())
                    .bind(spec.id)
                    .execute(&engine.db)
                    .await;
            }
            MediaJobResult::Failed(err) => {
                let _ =
                    sqlx::query("UPDATE downloads SET status='failed',error=?,updated_ms=? WHERE id=?")
                        .bind(err)
                        .bind(now_ms())
                        .bind(spec.id)
                        .execute(&engine.db)
                        .await;
            }
        }

        drop(_done_guard);
        let _ = app_handle.emit("dashboard-changed", spec.id);
    });

    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::http::same_site_redirect;
    use crate::media_accel::{build_ffmpeg_mux_args, send_stream_request};
    use reqwest::Method;
    use std::ffi::OsString;
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use tokio::net::TcpListener;

    #[test]
    fn validates_supported_youtube_urls() {
        assert!(is_youtube_url(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        ));
        assert!(is_youtube_url("https://youtu.be/dQw4w9WgXcQ?si=abc"));
        assert!(is_youtube_url("https://www.youtube.com/shorts/abc123XYZ"));
        assert!(is_youtube_url(
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RD"
        ));
        assert!(is_youtube_url("https://m.youtube.com/watch?v=dQw4w9WgXcQ"));

        assert!(!is_youtube_url("https://www.youtube.com/channel/UC123"));
        assert!(!is_youtube_url("https://example.com/file.zip"));
        assert!(!is_youtube_url("ftp://youtu.be/abc"));
        assert!(!is_youtube_url("https://user:pass@youtu.be/abc"));
    }

    #[test]
    fn probe_and_download_args_use_2026_player_client_chain_and_exclude_deprecated() {
        assert_eq!(PROBE_TIMEOUT, Duration::from_secs(60));

        let probe_args = build_probe_args("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert!(probe_args.iter().any(|a| a == "--force-ipv4"));
        let download_args = build_download_args(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            Path::new("ffmpeg.exe"),
            true,
            1080,
            "mp4",
            "out.%(ext)s",
            None,
        );

        for args in [&probe_args, &download_args] {
            let joined = args.join(" ");
            assert!(
                args.windows(2).any(|w| w[0] == "--extractor-args"
                    && w[1] == "youtube:player_client=tv,web_embedded,mweb,web"),
                "missing 2026 player_client chain in {joined}"
            );
            assert!(!joined.contains("android_vr"));
            assert!(!joined.contains("ios_downgraded"));
            assert!(!joined.contains("tv_embedded"));
        }

        assert!(download_args.iter().any(|a| a == "--no-continue"));
        assert!(download_args
            .windows(2)
            .any(|w| w[0] == "--progress-template" && w[1].starts_with("download:SF_PROG:")));
        assert!(download_args
            .windows(2)
            .any(|w| w[0] == "--progress-template" && w[1].starts_with("postprocess:SF_POST:")));
    }

    #[test]
    fn classifies_structured_youtube_errors() {
        assert_eq!(
            classify_ytdlp_error(
                "ERROR: [youtube] xyz: Sign in to confirm your age. This video may be inappropriate for some users."
            ),
            YouTubeError::AgeRestricted
        );
        assert_eq!(
            classify_ytdlp_error(
                "ERROR: [youtube] xyz: Video unavailable. The uploader has not made this video available in your country"
            ),
            YouTubeError::GeoBlocked
        );
        assert_eq!(
            classify_ytdlp_error(
                "WARNING: nsig extraction failed\nERROR: unable to download video data: HTTP Error 403: Forbidden\nplease try again"
            ),
            YouTubeError::RateLimited403
        );
        assert_eq!(
            classify_ytdlp_error(
                "ERROR: [youtube] xyz: Private video. Sign in if you've been granted access to this video"
            ),
            YouTubeError::PrivateVideo
        );
        assert_eq!(
            classify_ytdlp_error(
                "ERROR: Postprocessing: ffprobe and avprobe not found. Please install one."
            ),
            YouTubeError::EngineMissing("ffmpeg".to_string())
        );

        let missing = resolve_from_paths(Vec::<PathBuf>::new(), "yt-dlp").unwrap_err();
        assert_eq!(missing, YouTubeError::EngineMissing("yt-dlp".to_string()));
    }

    #[test]
    fn sidecar_resolver_prefers_app_data_bin_over_bundled_and_path() {
        let root = std::env::temp_dir().join(format!("sf_sidecar_test_{}", now_ms()));
        let app_data = root.join("app_data");
        let exe_dir = root.join("exe_dir");
        let res_dir = root.join("res_dir");
        let path_dir = root.join("path_dir");
        std::fs::create_dir_all(app_data.join("bin")).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(res_dir.join("bin")).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        let suffix = exe_suffix();
        let data_bin = app_data.join("bin").join(format!("yt-dlp{suffix}"));
        let exe_bin = exe_dir.join(format!("yt-dlp{suffix}"));
        let res_bin = res_dir.join("bin").join(format!("yt-dlp{suffix}"));
        let path_bin = path_dir.join(format!("yt-dlp{suffix}"));

        std::fs::write(&data_bin, b"updated").unwrap();
        std::fs::write(&exe_bin, b"bundled").unwrap();
        std::fs::write(&res_bin, b"resource").unwrap();
        std::fs::write(&path_bin, b"system").unwrap();

        let path_env = OsString::from(path_dir.as_os_str());
        let first = resolve_from_paths(
            sidecar_search_paths(
                Some(&app_data),
                Some(&exe_dir),
                Some(&res_dir),
                Some(&path_env),
                "yt-dlp",
            ),
            "yt-dlp",
        )
        .unwrap();
        assert_eq!(first, data_bin);

        // Removing app_data override falls back to bundled exe_dir before resource/PATH.
        std::fs::remove_file(&data_bin).unwrap();
        let fallback_exe = resolve_from_paths(
            sidecar_search_paths(
                Some(&app_data),
                Some(&exe_dir),
                Some(&res_dir),
                Some(&path_env),
                "yt-dlp",
            ),
            "yt-dlp",
        )
        .unwrap();
        assert_eq!(fallback_exe, exe_bin);

        // Removing exe_dir falls back to resource_dir.
        std::fs::remove_file(&exe_bin).unwrap();
        let fallback_res = resolve_from_paths(
            sidecar_search_paths(
                Some(&app_data),
                Some(&exe_dir),
                Some(&res_dir),
                Some(&path_env),
                "yt-dlp",
            ),
            "yt-dlp",
        )
        .unwrap();
        assert_eq!(fallback_res, res_bin);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_sidecar_search_paths_fall_back_to_homebrew_after_bundled() {
        let paths = sidecar_search_paths(
            None,
            Some(Path::new("/Applications/SignalField.app/Contents/MacOS")),
            Some(Path::new("/Applications/SignalField.app/Contents/Resources")),
            None,
            "yt-dlp",
        );
        let bundled = PathBuf::from("/Applications/SignalField.app/Contents/MacOS/yt-dlp");
        let apple_silicon_brew = PathBuf::from("/opt/homebrew/bin/yt-dlp");
        let intel_brew = PathBuf::from("/usr/local/bin/yt-dlp");
        let bundled_idx = paths.iter().position(|p| p == &bundled).unwrap();
        let arm_idx = paths.iter().position(|p| p == &apple_silicon_brew).unwrap();
        let intel_idx = paths.iter().position(|p| p == &intel_brew).unwrap();
        assert!(bundled_idx < arm_idx);
        assert!(arm_idx < intel_idx);
    }

    #[test]
    fn maps_probe_formats_to_video_and_audio_options() {
        let json = br#"{
            "title": "Sample 4K Showcase",
            "uploader": "Creator",
            "duration": 100.0,
            "formats": [
                {"has_drm": true, "format_id": "protected", "vcodec": "avc1", "acodec": "none", "height": 1080, "ext": "mp4", "filesize": 999999999, "vbr": 9999},
                {"format_id": "a", "vcodec": "none", "acodec": "mp4a.40.2", "ext": "m4a", "filesize": 1600000, "abr": 128},
                {"vcodec": "none", "acodec": "opus", "ext": "webm", "filesize": 1400000, "abr": 112},
                {"vcodec": "avc1", "acodec": "none", "height": 720, "ext": "mp4", "filesize": 12000000},
                {"format_id": "v1080", "vcodec": "avc1", "acodec": "none", "height": 1080, "ext": "mp4", "filesize": 25000000},
                {"vcodec": "vp9", "acodec": "none", "height": 2160, "ext": "webm", "filesize": 90000000}
            ]
        }"#;
        let (probe, _) = parse_ytdlp_json(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            json,
            std::env::temp_dir().to_string_lossy().into_owned(),
        )
        .unwrap();

        assert_eq!(probe.title, "Sample 4K Showcase");
        assert_eq!(
            probe.video_options[2].mp4_selector.as_deref(),
            Some("v1080+a")
        );
        assert_eq!(probe.audio_options[0].selector.as_deref(), Some("a"));
        assert_eq!(probe.audio_options[3].transfer_bytes, Some(1_600_000));
        assert_eq!(probe.duration_text, "1:40");
        assert_eq!(probe.video_options.len(), 5);
        assert_eq!(probe.video_options[0].label, "4K (2160p)");
        assert_eq!(probe.video_options[0].webm_bytes, Some(91_400_000));
        assert_eq!(probe.video_options[2].label, "1080p");
        assert_eq!(probe.video_options[2].mp4_bytes, Some(26_600_000));

        assert_eq!(probe.audio_options.len(), 4);
        assert_eq!(probe.audio_options[0].format, "mp3");
        assert_eq!(probe.audio_options[0].estimated_bytes, Some(4_000_000));
        assert_eq!(probe.audio_options[3].format, "wav");
        assert_eq!(probe.audio_options[3].estimated_bytes, Some(17_640_000));
    }

    #[test]
    fn parses_only_reported_bytes_and_media_postprocessors() {
        let mut p = ProgressNormalizer::new(false, 0);
        assert!(p
            .apply(&parse_ytdlp_progress_line("[download] 82.0% of 1.23GB"))
            .is_none());
        p.apply(&parse_ytdlp_progress_line(
            "SF_PROG:downloading|512 KiB|NA|None|NA|NA",
        ))
        .unwrap();
        assert_eq!(p.received(), 524_288);
        assert_eq!(p.percent, 0.0);
        p.apply(&parse_ytdlp_progress_line(
            "SF_PROG:downloading|NA|1000000|None|NA|None",
        ))
        .unwrap();
        assert_eq!(p.received(), 524_288);
        assert!(p
            .apply(&parse_ytdlp_progress_line("SF_POST:started|MetadataParser"))
            .is_none());
        p.apply(&parse_ytdlp_progress_line("SF_POST:started|ExtractAudio"))
            .unwrap();
        assert_eq!(p.stage, DownloadStage::Muxing);
        assert_eq!(p.percent, 95.0);
    }

    #[test]
    fn dual_stream_progress_uses_the_combined_size_from_the_first_tick() {
        let mut p = ProgressNormalizer::new(true, 1_230_000_000);
        for (line, bytes) in [
            ("SF_PROG:downloading|0|NA|25000|NA|None|video", 0),
            (
                "SF_PROG:downloading|524288|NA|16384|100000|NA|video",
                524_288,
            ),
            (
                "SF_PROG:downloading|20000000|1180000000|NA|NA|NA|video",
                20_000_000,
            ),
            (
                "SF_PROG:finished|1180000000|1180000000|NA|NA|NA|video",
                1_180_000_000,
            ),
            (
                "SF_PROG:finished|1180000000|1180000000|NA|NA|NA|video",
                1_180_000_000,
            ),
            (
                "SF_PROG:downloading|4500000|50000000|NA|NA|NA|audio",
                1_184_500_000,
            ),
            (
                "SF_PROG:finished|50000000|50000000|NA|NA|NA|audio",
                1_230_000_000,
            ),
        ] {
            p.apply(&parse_ytdlp_progress_line(line));
            assert_eq!(p.received(), bytes);
            assert_eq!(p.combined_total, 1_230_000_000);
            assert_eq!(p.percent, 95.0 * bytes as f64 / 1_230_000_000.0);
        }
        p.apply(&parse_ytdlp_progress_line("[Merger] Merging streams"))
            .unwrap();
        assert_eq!(p.percent, 95.0);
        p.apply(&parse_ytdlp_progress_line("SF_POST:finished|Merger"))
            .unwrap();
        assert_eq!(p.percent, 99.0); // Publication and the completed DB state own 100%.
        assert_eq!(p.received(), 1_230_000_000);
    }

    #[test]
    fn eta_uses_remaining_real_bytes_and_disappears_during_merge() {
        let now = Instant::now();
        let mut meter = RateMeter {
            at: now,
            bytes: 0,
            smoothed: 0.0,
        };
        let mut p = ProgressNormalizer::new(true, 1_000_000);
        p.apply(&parse_ytdlp_progress_line(
            "SF_PROG:downloading|250000|1000000|None|NA|1",
        ));
        let tick = meter.sample(now + Duration::from_secs(1), &p);
        assert_eq!(tick.eta_secs, Some(3));
        p.apply(&parse_ytdlp_progress_line("SF_POST:started|Merger"));
        assert_eq!(
            meter.sample(now + Duration::from_secs(2), &p).eta_secs,
            None
        );
    }

    #[tokio::test]
    async fn shutdown_cancels_downloads_and_probes_and_waits_for_cleanup() {
        let state = Arc::new(YoutubeState::default());
        let (mut download, download_guard) = state.register(17).unwrap();
        let (mut probe, probe_guard) = state.register(0).unwrap();
        let shutting_down = state.clone();
        let shutdown = tokio::spawn(async move { shutting_down.shutdown().await });
        download.changed().await.unwrap();
        probe.changed().await.unwrap();
        drop(probe_guard);
        assert!(state.register(18).is_err());
        assert!(!shutdown.is_finished());
        drop(download_guard);
        shutdown.await.unwrap();
    }

    #[test]
    fn cleans_playlist_urls_and_reports_network_failures() {
        assert_eq!(
            normalize_youtube_url("https://youtu.be/abc123?list=mix&t=9").unwrap(),
            "https://www.youtube.com/watch?v=abc123"
        );
        assert!(!is_youtube_url("https://youtube.com/shorts/a/b"));
        assert!(
            classify_ytdlp_error("Traceback: TimeoutError: read timed out")
                .to_string()
                .contains("network")
        );
        assert!(classify_ytdlp_error("No space left on device")
            .to_string()
            .contains("drive is full"));
    }

    #[tokio::test]
    async fn cleanup_removes_staging_dir_and_leftover_part_ytdl_files() {
        let root = std::env::temp_dir().join(format!("sf_cleanup_test_{}", now_ms()));
        let staging_dir = root.join(".sf-yt-deadbeef");
        tokio::fs::create_dir_all(&staging_dir).await.unwrap();

        let part = root.join("Sample Video.mp4.deadbeef.part");
        let staging_part = staging_dir.join("sf_media_1.f137.mp4.part");
        let staging_ytdl = staging_dir.join("sf_media_1.f137.mp4.ytdl");
        let folder_part = root.join("Sample Video.mp4.part");
        let folder_ytdl = root.join("Sample Video.mp4.ytdl");
        let folder_frag = root.join("sf_media_1.f137.mp4.part-Frag3");
        let other_job_part = root.join("sf_media_10.f137.mp4.part");
        let unrelated = root.join("Keep Me.mp4");

        for f in [
            &part,
            &staging_part,
            &staging_ytdl,
            &folder_part,
            &folder_ytdl,
            &folder_frag,
            &other_job_part,
            &unrelated,
        ] {
            tokio::fs::write(f, b"temp").await.unwrap();
        }

        cleanup_youtube_temp_files(&staging_dir).await.unwrap();

        assert!(!staging_dir.exists());
        assert!(part.exists());
        assert!(folder_part.exists());
        assert!(folder_ytdl.exists());
        assert!(folder_frag.exists());
        assert!(other_job_part.exists());
        assert!(unrelated.exists());

        let _ = tokio::fs::remove_dir_all(&root).await;
    }

    #[tokio::test]
    async fn canceling_youtube_job_terminates_process_tree_and_cleans_temp_files() {
        #[cfg(windows)]
        assert_eq!(build_taskkill_args(4242), ["/F", "/T", "/PID", "4242"]);

        let root = std::env::temp_dir().join(format!("sf_cancel_job_test_{}", now_ms()));
        let staging_dir = root.join(".sf-yt-cafebabe");
        tokio::fs::create_dir_all(&staging_dir).await.unwrap();

        let part = root.join("Cancel Video.mp4.cafebabe.part");
        let temp_part = staging_dir.join("sf_media_99.f137.mp4.part");
        let temp_ytdl = staging_dir.join("sf_media_99.f137.mp4.ytdl");
        tokio::fs::write(&part, b"part").await.unwrap();
        tokio::fs::write(&temp_part, b"part").await.unwrap();
        tokio::fs::write(&temp_ytdl, b"ytdl").await.unwrap();

        let state = Arc::new(YoutubeState::default());
        let (mut cancel_rx, done_guard) = state.register(99).unwrap();

        #[cfg(windows)]
        let mut cmd = {
            let mut c = spawn_hidden_command(Path::new("cmd"));
            c.args(["/C", "ping -n 30 127.0.0.1 > NUL"]);
            c
        };
        #[cfg(unix)]
        let mut cmd = {
            let mut c = spawn_hidden_command(Path::new("sh"));
            c.args(["-c", "sleep 30"]);
            c
        };

        let mut child = cmd.spawn().unwrap();
        assert!(child.id().is_some());

        let staging_clone = staging_dir.clone();

        let worker = tokio::spawn(async move {
            let _done_guard = done_guard;
            let _ = cancel_rx.changed().await;
            terminate_and_reap_child(&mut child).await;
            assert!(child.try_wait().unwrap().is_some());
            cleanup_youtube_temp_files(&staging_clone).await.unwrap();
        });

        assert!(state.cancel(99).await);
        worker.await.unwrap();
        assert!(!staging_dir.exists());
        assert!(part.exists());
        assert!(!state.cancel(99).await);

        let _ = tokio::fs::remove_dir_all(&root).await;
    }

    #[tokio::test]
    async fn sync_youtube_db_sizes_handles_null_grow_and_shrink_without_trigger_errors() {
        let root = std::env::temp_dir().join(format!("sf_yt_db_test_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let db_path = root.join("test.sqlite3");
        let dest = root.join("Test.mp4");
        let part = root.join("Test.mp4.part");
        let pool = crate::storage::open(&db_path).await.unwrap();

        sqlx::query("INSERT INTO downloads(id,source_url,display_name,destination_path,part_path,total_bytes,accepts_ranges,connections,created_ms,updated_ms,open_ended) VALUES(1,'https://youtu.be/dQw4w9WgXcQ','Test.mp4',?,?,NULL,0,4,1,1,1)")
            .bind(dest.to_string_lossy().as_ref())
            .bind(part.to_string_lossy().as_ref())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO chunks(download_id,start_byte,next_byte,end_byte) VALUES(1,0,0,9223372036854775807)")
            .execute(&pool)
            .await
            .unwrap();

        // NULL -> 100_000 -> grow to 150_000 -> shrink to 90_000 (smaller than estimate!)
        sync_youtube_db_progress(&pool, 1, 41_000, 100_000)
            .await
            .unwrap();
        sync_youtube_db_progress(&pool, 1, 120_000, 150_000)
            .await
            .unwrap();
        sync_youtube_db_progress(&pool, 1, 90_000, 90_000)
            .await
            .unwrap();

        let (total, next_byte, end_byte): (i64, i64, i64) = sqlx::query_as(
            "SELECT d.total_bytes, c.next_byte, c.end_byte FROM downloads d JOIN chunks c ON c.download_id=d.id WHERE d.id=1",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((total, next_byte, end_byte), (90_000, 90_000, 90_000));

        // An existing final file, including one that appeared mid-download, is never replaced.
        tokio::fs::write(&dest, b"existing").await.unwrap();
        let staged = root.join("muxed.mp4");
        tokio::fs::write(&staged, b"muxed output").await.unwrap();
        finish_download(&pool, 1, &staged, &root, "Test", "mp4", 90_000)
            .await
            .unwrap();
        let (status, name, bytes): (String, String, i64) = sqlx::query_as(
            "SELECT status,display_name,next_byte FROM downloads JOIN chunks ON downloads.id=chunks.download_id WHERE downloads.id=1"
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(
            (status.as_str(), name.as_str(), bytes),
            ("completed", "Test (1).mp4", 90_000)
        );
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), b"existing");
        assert_eq!(
            tokio::fs::read(root.join(name)).await.unwrap(),
            b"muxed output"
        );
        pool.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sanitizes_filenames_safely() {
        assert_eq!(
            sanitize_filename("My: Video / Part <1> | Best? *.. "),
            "My_ Video _ Part _1_ _ Best_ _"
        );
    }

    #[test]
    fn extracts_clean_site_branding_for_youtube_vimeo_and_generic() {
        let yt = extract_site_branding("https://youtu.be/dQw4w9WgXcQ", None, Some("Youtube"));
        assert_eq!(yt, (true, "YouTube".to_string(), "www.youtube.com".to_string()));

        let vimeo = extract_site_branding(
            "https://vimeo.com/123456",
            Some("https://vimeo.com/123456"),
            Some("Vimeo"),
        );
        assert_eq!(vimeo, (false, "Vimeo".to_string(), "vimeo.com".to_string()));

        let generic = extract_site_branding(
            "https://media.example.org/watch/42",
            Some("https://media.example.org/watch/42"),
            Some("generic"),
        );
        assert_eq!(generic.0, false);
        assert_eq!(generic.2, "media.example.org");
        assert!(!generic.1.is_empty());
        assert_ne!(generic.1.to_ascii_lowercase(), "generic");
    }

    #[test]
    fn bypass_predicate_skips_direct_files_and_filehosts_only() {
        for direct in [
            "https://downloads.example.com/setup.exe",
            "https://cdn.example.com/archive.zip?token=1",
            "https://docs.example.com/paper.pdf",
            "https://mirror.example.com/image.bin",
            "https://fuckingfast.co/abc123",
        ] {
            assert!(should_bypass_media_probe(direct), "expected bypass for {direct}");
        }
        for media_page in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://vimeo.com/12345678",
            "https://example.org/watch?v=clip",
        ] {
            assert!(!should_bypass_media_probe(media_page), "unexpected bypass for {media_page}");
        }
    }

    #[test]
    fn parallel_plan_checks_progressive_copy_and_redacts_sensitive_fields() {
        let mut specs = HashMap::new();
        specs.insert(
            "137".into(),
            StreamSpec {
                format_id: "137".into(),
                url: "https://cdn.example.com/v.mp4?token=secret-query-tok".into(),
                protocol: Some("https".into()),
                ext: Some("mp4".into()),
                vcodec: Some("avc1.640028".into()),
                acodec: Some("none".into()),
                headers: vec![
                    ("Authorization".into(), "Bearer super-secret-jwt".into()),
                    ("Cookie".into(), "session=super-secret-cookie".into()),
                ],
                filesize: Some(4_000_000),
                filesize_approx: None,
            },
        );
        specs.insert(
            "140".into(),
            StreamSpec {
                format_id: "140".into(),
                url: "https://cdn.example.com/a.m4a?sig=secret-audio-sig".into(),
                protocol: Some("https".into()),
                ext: Some("m4a".into()),
                vcodec: Some("none".into()),
                acodec: Some("mp4a.40.2".into()),
                headers: vec![("X-Custom-Token".into(), "secret-x".into())],
                filesize: Some(900_000),
                filesize_approx: None,
            },
        );
        specs.insert(
            "hls1".into(),
            StreamSpec {
                format_id: "hls1".into(),
                url: "https://cdn.example.com/master.m3u8".into(),
                protocol: Some("m3u8_native".into()),
                ext: Some("mp4".into()),
                vcodec: Some("avc1.640028".into()),
                acodec: Some("none".into()),
                headers: Vec::new(),
                filesize: None,
                filesize_approx: None,
            },
        );

        let plan = choose_parallel_plan(true, "mp4", Some("137+140"), &specs)
            .expect("progressive H.264+AAC MP4 must select VideoDual");
        let dbg = format!("{plan:?}");
        assert!(!dbg.contains("super-secret-jwt"));
        assert!(!dbg.contains("super-secret-cookie"));
        assert!(!dbg.contains("secret-query-tok"));
        assert!(!dbg.contains("secret-audio-sig"));
        assert!(!dbg.contains("secret-x"));

        assert!(choose_parallel_plan(true, "mp4", Some("hls1+140"), &specs).is_none());

        let args = build_download_args_with_opts(
            "https://vimeo.com/123456",
            Path::new("ffmpeg.exe"),
            true,
            1080,
            "mp4",
            "out.%(ext)s",
            Some("hls1"),
            false,
        );
        let joined = args.join(" ");
        assert!(joined.contains("--concurrent-fragments 12"));
        assert!(joined.contains("--http-chunk-size 10M"));
        assert!(joined.contains("--buffer-size 64K"));
        assert!(joined.contains("Merger:-c copy"));
        assert!(!joined.contains("--force-ipv4"));
        assert!(!joined.contains("youtube:player_client"));

        let args_v4 = build_download_args_with_opts(
            "https://vimeo.com/123456",
            Path::new("ffmpeg.exe"),
            true,
            1080,
            "mp4",
            "out.%(ext)s",
            Some("hls1"),
            true,
        );
        assert!(args_v4.iter().any(|a| a == "--force-ipv4"));

        let mux_args = build_ffmpeg_mux_args(
            &plan,
            Some(Path::new("v.mp4")),
            Some(Path::new("a.m4a")),
            Path::new("out.mp4"),
        )
        .unwrap();
        assert!(mux_args.windows(2).any(|w| w == ["-c", "copy"]));
        assert!(mux_args.windows(2).any(|w| w == ["-movflags", "+faststart"]));

        let audio_plan = AccelPlan::AudioOnly {
            audio: specs.get("140").unwrap().clone(),
            format: "mp3".into(),
        };
        let mp3_args =
            build_ffmpeg_mux_args(&audio_plan, None, Some(Path::new("a.m4a")), Path::new("out.mp3"))
                .unwrap();
        assert!(mp3_args.windows(2).any(|w| w == ["-c:a", "libmp3lame"]));
    }

    fn test_bin_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin")
    }

    fn resolve_test_binary(prefix: &str, fallback_exe: &str) -> PathBuf {
        let bin_dir = test_bin_dir();
        if let Ok(entries) = std::fs::read_dir(&bin_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if name.starts_with(prefix) && p.is_file() {
                        return p;
                    }
                }
            }
        }
        PathBuf::from(fallback_exe)
    }

    fn test_ffmpeg_bin() -> PathBuf {
        resolve_test_binary("ffmpeg-", "ffmpeg")
    }

    fn test_ytdlp_bin() -> PathBuf {
        resolve_test_binary("yt-dlp-", "yt-dlp")
    }

    async fn shared_media_fixtures() -> &'static (Vec<u8>, Vec<u8>, Vec<u8>) {
        static FIXTURES: tokio::sync::OnceCell<(Vec<u8>, Vec<u8>, Vec<u8>)> =
            tokio::sync::OnceCell::const_new();
        FIXTURES
            .get_or_init(|| async {
                let root = std::env::temp_dir().join(format!("sf_shared_fx_{}", now_ms()));
                let _ = std::fs::create_dir_all(&root);
                let out = generate_media_fixtures(&root, 2, "4000k", 20).await;
                let _ = std::fs::remove_dir_all(&root);
                out
            })
            .await
    }

    async fn generate_media_fixtures(
        dir: &Path,
        video_secs: u32,
        video_bitrate: &str,
        audio_secs: u32,
    ) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let ffmpeg = test_ffmpeg_bin();
        let video_path = dir.join("fixture_video.mp4");
        let audio_path = dir.join("fixture_audio.m4a");
        let combined_path = dir.join("fixture_combined.mp4");

        let mut cmd_v = spawn_hidden_command(&ffmpeg);
        let out_v = cmd_v
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=s=480x270:r=30:d={video_secs}"),
                "-vf",
                "noise=alls=80:allf=t",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-b:v",
                video_bitrate,
                "-minrate",
                video_bitrate,
                "-maxrate",
                video_bitrate,
                "-bufsize",
                "4M",
                "-pix_fmt",
                "yuv420p",
                video_path.to_string_lossy().as_ref(),
            ])
            .output()
            .await
            .expect("ffmpeg must generate fixture video");
        assert!(
            out_v.status.success(),
            "ffmpeg fixture video failed: {}",
            String::from_utf8_lossy(&out_v.stderr)
        );

        let mut cmd_a = spawn_hidden_command(&ffmpeg);
        let out_a = cmd_a
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                &format!("anoisesrc=d={audio_secs}:c=pink"),
                "-ac",
                "2",
                "-c:a",
                "aac",
                "-b:a",
                "320k",
                audio_path.to_string_lossy().as_ref(),
            ])
            .output()
            .await
            .expect("ffmpeg must generate fixture audio");
        assert!(
            out_a.status.success(),
            "ffmpeg fixture audio failed: {}",
            String::from_utf8_lossy(&out_a.stderr)
        );

        let mut cmd_c = spawn_hidden_command(&ffmpeg);
        let out_c = cmd_c
            .args([
                "-y",
                "-i",
                video_path.to_string_lossy().as_ref(),
                "-i",
                audio_path.to_string_lossy().as_ref(),
                "-c",
                "copy",
                "-shortest",
                "-movflags",
                "+faststart",
                combined_path.to_string_lossy().as_ref(),
            ])
            .output()
            .await
            .expect("ffmpeg must mux combined fixture");
        assert!(
            out_c.status.success(),
            "ffmpeg combined fixture failed: {}",
            String::from_utf8_lossy(&out_c.stderr)
        );

        (
            tokio::fs::read(&video_path).await.unwrap(),
            tokio::fs::read(&audio_path).await.unwrap(),
            tokio::fs::read(&combined_path).await.unwrap(),
        )
    }

    struct LoopbackRouteData {
        video: Vec<u8>,
        audio: Vec<u8>,
        combined: Vec<u8>,
        force_200: bool,
        fail_403_after_video_chunks: Option<usize>,
        rate_limit_429_once: AtomicBool,
        stall_first_video_pass: AtomicBool,
        slow_chunk_delay: Option<Duration>,
        redirect_target: Option<String>,
        per_conn_bps: Option<u64>,
    }

    #[derive(Default)]
    struct LoopbackStats {
        video_full_range_reqs: AtomicUsize,
        audio_full_range_reqs: AtomicUsize,
        fallback_reqs: AtomicUsize,
        redirect_dest_headers: std::sync::Mutex<Vec<HashMap<String, String>>>,
        video_bytes_served: std::sync::atomic::AtomicU64,
    }

    fn parse_range_header(hdr: Option<&str>, total: usize) -> Option<(usize, usize)> {
        let raw = hdr?.trim().strip_prefix("bytes=")?;
        let (s, e) = raw.split_once('-')?;
        let start = s.trim().parse::<usize>().ok()?;
        let end = if e.trim().is_empty() {
            total.checked_sub(1)?
        } else {
            e.trim().parse::<usize>().ok()?.min(total.checked_sub(1)?)
        };
        (start <= end && start < total).then_some((start, end))
    }

    async fn read_http_request(
        sock: &mut tokio::net::TcpStream,
    ) -> Option<(String, String, HashMap<String, String>)> {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::with_capacity(2048);
        let mut tmp = [0u8; 1024];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if buf.len() > 16384 {
                return None;
            }
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let raw = String::from_utf8_lossy(&buf[..header_end]);
        let mut lines = raw.lines();
        let req_line = lines.next()?.trim().to_string();
        let mut parts = req_line.split_whitespace();
        let method = parts.next()?.to_ascii_uppercase();
        let path = parts.next()?.to_string();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        Some((method, path, headers))
    }

    async fn write_payload_maybe_paced(
        sock: &mut tokio::net::TcpStream,
        slice: &[u8],
        slow_delay: Option<Duration>,
        per_conn_bps: Option<u64>,
    ) -> std::io::Result<()> {
        use tokio::io::AsyncWriteExt;
        let step = if slow_delay.is_some() {
            16 * 1024
        } else if per_conn_bps.is_some() {
            64 * 1024
        } else {
            slice.len().max(1)
        };
        let started = Instant::now();
        let mut sent = 0usize;
        for chunk in slice.chunks(step) {
            sock.write_all(chunk).await?;
            sent += chunk.len();
            if let Some(d) = slow_delay {
                tokio::time::sleep(d).await;
            } else if let Some(bps) = per_conn_bps {
                let target = Duration::from_secs_f64(sent as f64 / bps as f64);
                let elapsed = started.elapsed();
                if target > elapsed {
                    tokio::time::sleep(target - elapsed).await;
                }
            }
        }
        sock.flush().await
    }

    async fn spawn_loopback_server_on(
        addr: std::net::SocketAddr,
        data: Arc<LoopbackRouteData>,
    ) -> (std::net::SocketAddr, Arc<LoopbackStats>, tokio::task::JoinHandle<()>) {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind(addr).await.unwrap();
        let bound = listener.local_addr().unwrap();
        let stats = Arc::new(LoopbackStats::default());
        let stats_srv = stats.clone();

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let data = data.clone();
                let stats = stats_srv.clone();
                tokio::spawn(async move {
                    loop {
                        let Some((method, full_path, headers)) = read_http_request(&mut sock).await
                        else {
                            break;
                        };
                        let path = full_path.split('?').next().unwrap_or(&full_path);

                        if path == "/redirect" {
                            if let Some(loc) = &data.redirect_target {
                                let head = format!(
                                    "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                );
                                let _ = sock.write_all(head.as_bytes()).await;
                                break;
                            }
                        }

                        if path == "/dest.mp4" {
                            stats.redirect_dest_headers.lock().unwrap().push(headers.clone());
                        }

                        if path == "/watch.html" {
                            let html = format!(
                                "<!doctype html><html><head><title>Loopback Test Media</title></head><body><video controls src=\"http://{bound}/fallback.mp4\"></video></body></html>"
                            );
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                html.len()
                            );
                            let _ = sock.write_all(head.as_bytes()).await;
                            if method != "HEAD" {
                                let _ = sock.write_all(html.as_bytes()).await;
                            }
                            break;
                        }

                        if data.rate_limit_429_once.swap(false, Ordering::SeqCst) {
                            let resp = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = sock.write_all(resp.as_bytes()).await;
                            break;
                        }

                        let (bytes, ctype, is_video_route, is_audio_route) = match path {
                            "/video.mp4" | "/dest.mp4" => (&data.video, "video/mp4", true, false),
                            "/audio.m4a" => (&data.audio, "audio/mp4", false, true),
                            "/combined.mp4" => (&data.combined, "video/mp4", true, false),
                            "/fallback.mp4" => {
                                stats.fallback_reqs.fetch_add(1, Ordering::Relaxed);
                                (&data.combined, "video/mp4", false, false)
                            }
                            _ => {
                                let _ = sock
                                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                    .await;
                                break;
                            }
                        };

                        let parsed_range =
                            parse_range_header(headers.get("range").map(String::as_str), bytes.len());
                        let is_full_chunk = parsed_range.is_some_and(|(s, e)| e.saturating_sub(s) > 1);

                        if is_video_route && is_full_chunk {
                            let idx = stats.video_full_range_reqs.fetch_add(1, Ordering::SeqCst);
                            if let Some(limit) = data.fail_403_after_video_chunks {
                                if idx >= limit {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                        .await;
                                    break;
                                }
                            }
                            if data.stall_first_video_pass.swap(false, Ordering::SeqCst) {
                                // Hold connection open after initial header until client times out / closes.
                                let _ = tokio::time::sleep(Duration::from_secs(5)).await;
                                break;
                            }
                        } else if is_audio_route && is_full_chunk {
                            stats.audio_full_range_reqs.fetch_add(1, Ordering::Relaxed);
                        }

                        if let Some((start, end)) = parsed_range.filter(|_| !data.force_200) {
                            let slice = &bytes[start..=end];
                            let head = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Type: {ctype}\r\nAccept-Ranges: bytes\r\nETag: \"sf-loopback-v1\"\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len(),
                                slice.len(),
                            );
                            if sock.write_all(head.as_bytes()).await.is_err() {
                                break;
                            }
                            if method != "HEAD" {
                                if write_payload_maybe_paced(
                                    &mut sock,
                                    slice,
                                    is_video_route.then_some(data.slow_chunk_delay).flatten(),
                                    data.per_conn_bps,
                                )
                                .await
                                .is_err()
                                {
                                    break;
                                }
                                if is_video_route {
                                    stats
                                        .video_bytes_served
                                        .fetch_add(slice.len() as u64, Ordering::Relaxed);
                                }
                            }
                        } else {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nAccept-Ranges: bytes\r\nETag: \"sf-loopback-v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len(),
                            );
                            if sock.write_all(head.as_bytes()).await.is_err() {
                                break;
                            }
                            if method != "HEAD" {
                                let _ = write_payload_maybe_paced(
                                    &mut sock,
                                    bytes,
                                    None,
                                    data.per_conn_bps,
                                )
                                .await;
                            }
                        }
                        break;
                    }
                });
            }
        });
        (bound, stats, handle)
    }

    async fn setup_test_job(
        root: &Path,
        id: i64,
        url: &str,
        stem: &str,
        ext: &str,
        total_est: u64,
    ) -> (Arc<Engine>, Arc<YoutubeState>, PathBuf, PathBuf, watch::Receiver<bool>, JobCompletionGuard)
    {
        let out_dir = root.join("downloads");
        let staging_dir = root.join(format!("staging_{id}"));
        tokio::fs::create_dir_all(&out_dir).await.unwrap();
        tokio::fs::create_dir_all(&staging_dir).await.unwrap();
        let db_path = root.join("test.sqlite3");
        let pool = crate::storage::open(&db_path).await.unwrap();
        let engine = Arc::new(Engine::open(pool.clone(), |_| {}).await.unwrap());
        let state = Arc::new(YoutubeState::default());

        let dest = out_dir.join(format!("{stem}.{ext}"));
        let part = staging_dir.join("media.part");
        let total_opt = (total_est > 0).then(|| i64::try_from(total_est).unwrap());
        let chunk_end = total_opt.unwrap_or(i64::MAX);
        sqlx::query("INSERT INTO downloads(id,source_url,display_name,destination_path,part_path,total_bytes,accepts_ranges,connections,created_ms,updated_ms,open_ended,site_domain) VALUES(?,?,?,?,?,?,1,8,1,1,?,?)")
            .bind(id)
            .bind(url)
            .bind(format!("{stem}.{ext}"))
            .bind(dest.to_string_lossy().as_ref())
            .bind(part.to_string_lossy().as_ref())
            .bind(total_opt)
            .bind(total_opt.is_none())
            .bind("127.0.0.1")
            .execute(&engine.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO chunks(download_id,start_byte,next_byte,end_byte) VALUES(?,0,0,?)")
            .bind(id)
            .bind(chunk_end)
            .execute(&engine.db)
            .await
            .unwrap();

        let (cancel_rx, done_guard) = state.register(id).unwrap();
        (engine, state, out_dir, staging_dir, cancel_rx, done_guard)
    }

    #[tokio::test]
    async fn loopback_parallel_video_audio_and_ffmpeg_copy_mux_completes() {
        let root = std::env::temp_dir().join(format!("sf_loop_dual_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let (video, audio, combined) = shared_media_fixtures().await.clone();
        assert!(video.len() > 512 * 1024 && audio.len() > 512 * 1024);

        let (addr, stats, srv) = spawn_loopback_server_on(
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(LoopbackRouteData {
                video: video.clone(),
                audio: audio.clone(),
                combined,
                force_200: false,
                fail_403_after_video_chunks: None,
                rate_limit_429_once: AtomicBool::new(false),
                stall_first_video_pass: AtomicBool::new(false),
                slow_chunk_delay: None,
                redirect_target: None,
                per_conn_bps: None,
            }),
        )
        .await;

        let watch_url = format!("http://{addr}/watch.html");
        let (engine, state, out_dir, staging_dir, cancel_rx, _guard) =
            setup_test_job(&root, 1, &watch_url, "DualClip", "mp4", (video.len() + audio.len()) as u64)
                .await;

        let plan = AccelPlan::VideoDual {
            video: StreamSpec {
                format_id: "v1".into(),
                url: format!("http://{addr}/video.mp4"),
                protocol: Some("https".into()),
                ext: Some("mp4".into()),
                vcodec: Some("avc1.640028".into()),
                acodec: Some("none".into()),
                headers: Vec::new(),
                filesize: Some(video.len() as u64),
                filesize_approx: None,
            },
            audio: StreamSpec {
                format_id: "a1".into(),
                url: format!("http://{addr}/audio.m4a"),
                protocol: Some("https".into()),
                ext: Some("m4a".into()),
                vcodec: Some("none".into()),
                acodec: Some("mp4a.40.2".into()),
                headers: Vec::new(),
                filesize: Some(audio.len() as u64),
                filesize_approx: None,
            },
            format: "mp4".into(),
        };

        let seen_progress = Arc::new(std::sync::Mutex::new(Vec::<QueueProgress>::new()));
        let seen_clone = seen_progress.clone();
        let state_cb = state.clone_handle();
        let emit_change: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(move |id| {
            if let Some(p) = state_cb.progress().get(&id).copied() {
                seen_clone.lock().unwrap().push(p);
            }
        });

        let spec = MediaJobSpec {
            id: 1,
            url: watch_url,
            is_video: true,
            resolution: 1080,
            format: "mp4".into(),
            folder: out_dir.clone(),
            stem_clean: "DualClip".into(),
            staging_dir: staging_dir.clone(),
            staging_stem: "sf_dual_1".into(),
            selector: Some("v1+a1".into()),
            total_est: (video.len() + audio.len()) as u64,
            parallel_plan: Some(plan),
            ytdlp_bin: test_ytdlp_bin(),
            ffmpeg_bin: test_ffmpeg_bin(),
            stall_policy: StallPolicy::default(),
        };

        let res = execute_media_job(&spec, &engine, &state, cancel_rx, emit_change).await;
        cleanup_youtube_temp_files(&spec.staging_dir).await.unwrap();
        match res {
            MediaJobResult::Completed(n) => assert_eq!(n, (video.len() + audio.len()) as u64),
            MediaJobResult::Cancelled => panic!("unexpected cancel"),
            MediaJobResult::Failed(e) => panic!("unexpected fail: {e}"),
        }

        assert!(stats.video_full_range_reqs.load(Ordering::Relaxed) >= 2);
        assert!(stats.audio_full_range_reqs.load(Ordering::Relaxed) >= 2);
        assert!(out_dir.join("DualClip.mp4").exists());
        assert!(!staging_dir.exists());
        assert!(seen_progress.lock().unwrap().iter().all(|p| p.percent < 100.0));

        let status: String = sqlx::query_scalar("SELECT status FROM downloads WHERE id=1")
            .fetch_one(&engine.db)
            .await
            .unwrap();
        assert_eq!(status, "completed");

        srv.abort();
        engine.db.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn loopback_parallel_audio_only_m4a_completes() {
        let root = std::env::temp_dir().join(format!("sf_loop_aud_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let (video, audio, combined) = shared_media_fixtures().await.clone();
        assert!(audio.len() > 512 * 1024);

        let (addr, stats, srv) = spawn_loopback_server_on(
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(LoopbackRouteData {
                video,
                audio: audio.clone(),
                combined,
                force_200: false,
                fail_403_after_video_chunks: None,
                rate_limit_429_once: AtomicBool::new(false),
                stall_first_video_pass: AtomicBool::new(false),
                slow_chunk_delay: None,
                redirect_target: None,
                per_conn_bps: None,
            }),
        )
        .await;

        let watch_url = format!("http://{addr}/watch.html");
        let (engine, state, out_dir, staging_dir, cancel_rx, _guard) =
            setup_test_job(&root, 1, &watch_url, "AudioTrack", "m4a", audio.len() as u64).await;

        let spec = MediaJobSpec {
            id: 1,
            url: watch_url,
            is_video: false,
            resolution: 1080,
            format: "m4a".into(),
            folder: out_dir.clone(),
            stem_clean: "AudioTrack".into(),
            staging_dir: staging_dir.clone(),
            staging_stem: "sf_aud_1".into(),
            selector: Some("a1".into()),
            total_est: audio.len() as u64,
            parallel_plan: Some(AccelPlan::AudioOnly {
                audio: StreamSpec {
                    format_id: "a1".into(),
                    url: format!("http://{addr}/audio.m4a"),
                    protocol: Some("https".into()),
                    ext: Some("m4a".into()),
                    vcodec: Some("none".into()),
                    acodec: Some("mp4a.40.2".into()),
                    headers: Vec::new(),
                    filesize: Some(audio.len() as u64),
                    filesize_approx: None,
                },
                format: "m4a".into(),
            }),
            ytdlp_bin: test_ytdlp_bin(),
            ffmpeg_bin: test_ffmpeg_bin(),
            stall_policy: StallPolicy::default(),
        };

        let emit: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(|_| {});
        let res = execute_media_job(&spec, &engine, &state, cancel_rx, emit).await;
        cleanup_youtube_temp_files(&spec.staging_dir).await.unwrap();
        match res {
            MediaJobResult::Completed(n) => assert_eq!(n, audio.len() as u64),
            other => panic!("unexpected result: {}", match other {
                MediaJobResult::Failed(e) => e,
                MediaJobResult::Cancelled => "cancelled".into(),
                MediaJobResult::Completed(_) => unreachable!(),
            }),
        }
        assert!(stats.audio_full_range_reqs.load(Ordering::Relaxed) >= 2);
        assert!(out_dir.join("AudioTrack.m4a").exists());
        assert!(!staging_dir.exists());

        srv.abort();
        engine.db.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn loopback_cross_site_redirect_strips_sensitive_headers() {
        let orig = reqwest::Url::parse("http://127.0.0.1:8080/redirect").unwrap();
        let same_host = reqwest::Url::parse("http://127.0.0.1:8080/dest.mp4").unwrap();
        let diff_host = reqwest::Url::parse("http://127.0.0.2:8080/dest.mp4").unwrap();
        assert!(same_site_redirect(&orig, &same_host));
        assert!(!same_site_redirect(&orig, &diff_host));

        let root = std::env::temp_dir().join(format!("sf_loop_redir_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let payload = vec![b'A'; 4096];

        let dest_data = Arc::new(LoopbackRouteData {
            video: payload.clone(),
            audio: Vec::new(),
            combined: Vec::new(),
            force_200: false,
            fail_403_after_video_chunks: None,
            rate_limit_429_once: AtomicBool::new(false),
            stall_first_video_pass: AtomicBool::new(false),
            slow_chunk_delay: None,
            redirect_target: None,
            per_conn_bps: None,
        });
        let dest_addr_candidates = [
            std::net::SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), 0)),
            std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 0)),
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        ];
        let mut bound_dest = None;
        for candidate in dest_addr_candidates {
            if TcpListener::bind(candidate).await.is_ok() {
                bound_dest = Some(spawn_loopback_server_on(candidate, dest_data.clone()).await);
                break;
            }
        }
        let (dest_addr, dest_stats, dest_srv) =
            bound_dest.expect("at least one loopback address must bind");

        let (src_addr, _src_stats, src_srv) = spawn_loopback_server_on(
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(LoopbackRouteData {
                video: Vec::new(),
                audio: Vec::new(),
                combined: Vec::new(),
                force_200: false,
                fail_403_after_video_chunks: None,
                rate_limit_429_once: AtomicBool::new(false),
                stall_first_video_pass: AtomicBool::new(false),
                slow_chunk_delay: None,
                redirect_target: Some(format!("http://{dest_addr}/dest.mp4")),
                per_conn_bps: None,
            }),
        )
        .await;

        let pool = crate::storage::open(&root.join("redir.sqlite3")).await.unwrap();
        let engine = Engine::open(pool, |_| {}).await.unwrap();
        let client = engine.http_client();
        let src_url = reqwest::Url::parse(&format!("http://{src_addr}/redirect")).unwrap();
        let headers = vec![
            ("Authorization".into(), "Bearer secret".into()),
            ("Cookie".into(), "sid=xyz".into()),
            ("Referer".into(), "https://origin.example/".into()),
            ("User-Agent".into(), "SignalFieldTest/1.0".into()),
            ("X-Auth".into(), "topsecret".into()),
        ];

        let resp = send_stream_request(&client, Method::GET, &src_url, &headers, None, None)
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let seen = dest_stats.redirect_dest_headers.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let h = &seen[0];
        assert!(!h.contains_key("authorization"));
        assert!(!h.contains_key("cookie"));
        assert!(!h.contains_key("referer"));
        assert!(!h.contains_key("x-auth"));
        assert_eq!(h.get("user-agent").map(String::as_str), Some("SignalFieldTest/1.0"));

        src_srv.abort();
        dest_srv.abort();
        engine.db.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn loopback_invalid_range_falls_back_cleanly_to_ytdlp() {
        let root = std::env::temp_dir().join(format!("sf_loop_200fb_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let (video, audio, combined) = shared_media_fixtures().await.clone();

        let (addr, stats, srv) = spawn_loopback_server_on(
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(LoopbackRouteData {
                video,
                audio,
                combined: combined.clone(),
                force_200: true,
                fail_403_after_video_chunks: None,
                rate_limit_429_once: AtomicBool::new(false),
                stall_first_video_pass: AtomicBool::new(false),
                slow_chunk_delay: None,
                redirect_target: None,
                per_conn_bps: None,
            }),
        )
        .await;

        let watch_url = format!("http://{addr}/watch.html");
        let (engine, state, out_dir, staging_dir, cancel_rx, _guard) =
            setup_test_job(&root, 1, &watch_url, "RangeFallback", "mp4", combined.len() as u64).await;

        let spec = MediaJobSpec {
            id: 1,
            url: watch_url,
            is_video: true,
            resolution: 1080,
            format: "mp4".into(),
            folder: out_dir.clone(),
            stem_clean: "RangeFallback".into(),
            staging_dir: staging_dir.clone(),
            staging_stem: "sf_200fb_1".into(),
            selector: None,
            total_est: combined.len() as u64,
            parallel_plan: Some(AccelPlan::VideoSingle {
                video: StreamSpec {
                    format_id: "v1".into(),
                    url: format!("http://{addr}/combined.mp4"),
                    protocol: Some("https".into()),
                    ext: Some("mp4".into()),
                    vcodec: Some("avc1.640028".into()),
                    acodec: Some("mp4a.40.2".into()),
                    headers: Vec::new(),
                    filesize: Some(combined.len() as u64),
                    filesize_approx: None,
                },
                format: "mp4".into(),
            }),
            ytdlp_bin: test_ytdlp_bin(),
            ffmpeg_bin: test_ffmpeg_bin(),
            stall_policy: StallPolicy::default(),
        };

        let emit: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(|_| {});
        let res = execute_media_job(&spec, &engine, &state, cancel_rx, emit).await;
        cleanup_youtube_temp_files(&spec.staging_dir).await.unwrap();
        match res {
            MediaJobResult::Completed(n) => assert!(n > 0),
            MediaJobResult::Failed(e) => panic!("expected yt-dlp fallback success, got {e}"),
            MediaJobResult::Cancelled => panic!("unexpected cancel"),
        }
        assert!(stats.fallback_reqs.load(Ordering::Relaxed) >= 1);
        assert!(out_dir.join("RangeFallback.mp4").exists());
        assert!(!staging_dir.exists());

        srv.abort();
        engine.db.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn loopback_mid_transfer_403_drains_cleans_resets_counter_and_completes() {
        let root = std::env::temp_dir().join(format!("sf_loop_403fb_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let (video, audio, combined) = shared_media_fixtures().await.clone();

        let (addr, stats, srv) = spawn_loopback_server_on(
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(LoopbackRouteData {
                video: video.clone(),
                audio,
                combined: combined.clone(),
                force_200: false,
                fail_403_after_video_chunks: Some(1),
                rate_limit_429_once: AtomicBool::new(false),
                stall_first_video_pass: AtomicBool::new(false),
                slow_chunk_delay: None,
                redirect_target: None,
                per_conn_bps: None,
            }),
        )
        .await;

        let watch_url = format!("http://{addr}/watch.html");
        let (engine, state, out_dir, staging_dir, cancel_rx, _guard) =
            setup_test_job(&root, 1, &watch_url, "Mid403", "mp4", combined.len() as u64).await;

        let events = Arc::new(std::sync::Mutex::new(Vec::<QueueProgress>::new()));
        let events_cb = events.clone();
        let state_cb = state.clone_handle();
        let emit: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(move |id| {
            if let Some(p) = state_cb.progress().get(&id).copied() {
                events_cb.lock().unwrap().push(p);
            }
        });

        let spec = MediaJobSpec {
            id: 1,
            url: watch_url,
            is_video: true,
            resolution: 1080,
            format: "mp4".into(),
            folder: out_dir.clone(),
            stem_clean: "Mid403".into(),
            staging_dir: staging_dir.clone(),
            staging_stem: "sf_403_1".into(),
            selector: None,
            total_est: video.len() as u64,
            parallel_plan: Some(AccelPlan::VideoSingle {
                video: StreamSpec {
                    format_id: "v1".into(),
                    url: format!("http://{addr}/video.mp4"),
                    protocol: Some("https".into()),
                    ext: Some("mp4".into()),
                    vcodec: Some("avc1.640028".into()),
                    acodec: Some("none".into()),
                    headers: Vec::new(),
                    filesize: Some(video.len() as u64),
                    filesize_approx: None,
                },
                format: "mp4".into(),
            }),
            ytdlp_bin: test_ytdlp_bin(),
            ffmpeg_bin: test_ffmpeg_bin(),
            stall_policy: StallPolicy::default(),
        };

        let res = execute_media_job(&spec, &engine, &state, cancel_rx, emit).await;
        cleanup_youtube_temp_files(&spec.staging_dir).await.unwrap();
        let final_bytes = match res {
            MediaJobResult::Completed(n) => n,
            MediaJobResult::Failed(e) => panic!("fallback failed: {e}"),
            MediaJobResult::Cancelled => panic!("unexpected cancel"),
        };

        // Replacement attempt count must reflect only the replacement stream, not summed attempts.
        assert!(final_bytes > 0 && final_bytes <= (combined.len() as u64) + 1024);
        assert!(stats.fallback_reqs.load(Ordering::Relaxed) >= 1);
        let log = events.lock().unwrap();
        assert!(
            log.iter().any(|p| p.retrying && p.received == 0),
            "expected retrying=true reset event after fallback"
        );
        assert!(out_dir.join("Mid403.mp4").exists());
        assert!(!staging_dir.exists());

        srv.abort();
        engine.db.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn loopback_rate_limit_429_retry_after_backs_off_and_succeeds() {
        let root = std::env::temp_dir().join(format!("sf_loop_429_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let (_video, audio, combined) = shared_media_fixtures().await.clone();

        let (addr, _stats, srv) = spawn_loopback_server_on(
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(LoopbackRouteData {
                video: Vec::new(),
                audio: audio.clone(),
                combined,
                force_200: false,
                fail_403_after_video_chunks: None,
                rate_limit_429_once: AtomicBool::new(true),
                stall_first_video_pass: AtomicBool::new(false),
                slow_chunk_delay: None,
                redirect_target: None,
                per_conn_bps: None,
            }),
        )
        .await;

        let watch_url = format!("http://{addr}/watch.html");
        let (engine, state, out_dir, staging_dir, cancel_rx, _guard) =
            setup_test_job(&root, 1, &watch_url, "Rate429", "m4a", audio.len() as u64).await;

        let spec = MediaJobSpec {
            id: 1,
            url: watch_url,
            is_video: false,
            resolution: 1080,
            format: "m4a".into(),
            folder: out_dir.clone(),
            stem_clean: "Rate429".into(),
            staging_dir: staging_dir.clone(),
            staging_stem: "sf_429_1".into(),
            selector: Some("a1".into()),
            total_est: audio.len() as u64,
            parallel_plan: Some(AccelPlan::AudioOnly {
                audio: StreamSpec {
                    format_id: "a1".into(),
                    url: format!("http://{addr}/audio.m4a"),
                    protocol: Some("https".into()),
                    ext: Some("m4a".into()),
                    vcodec: Some("none".into()),
                    acodec: Some("mp4a.40.2".into()),
                    headers: Vec::new(),
                    filesize: Some(audio.len() as u64),
                    filesize_approx: None,
                },
                format: "m4a".into(),
            }),
            ytdlp_bin: test_ytdlp_bin(),
            ffmpeg_bin: test_ffmpeg_bin(),
            stall_policy: StallPolicy::default(),
        };

        let started = Instant::now();
        let emit: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(|_| {});
        let res = execute_media_job(&spec, &engine, &state, cancel_rx, emit).await;
        cleanup_youtube_temp_files(&spec.staging_dir).await.unwrap();
        assert!(matches!(res, MediaJobResult::Completed(_)));
        assert!(started.elapsed() >= Duration::from_millis(900));

        srv.abort();
        engine.db.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn loopback_cancel_during_parallel_download_cleans_staging() {
        let root = std::env::temp_dir().join(format!("sf_loop_cancel_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let (video, audio, combined) = shared_media_fixtures().await.clone();

        let (addr, _stats, srv) = spawn_loopback_server_on(
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(LoopbackRouteData {
                video: video.clone(),
                audio,
                combined,
                force_200: false,
                fail_403_after_video_chunks: None,
                rate_limit_429_once: AtomicBool::new(false),
                stall_first_video_pass: AtomicBool::new(false),
                slow_chunk_delay: Some(Duration::from_millis(20)),
                redirect_target: None,
                per_conn_bps: None,
            }),
        )
        .await;

        let watch_url = format!("http://{addr}/watch.html");
        let (engine, state, out_dir, staging_dir, cancel_rx, _guard) =
            setup_test_job(&root, 1, &watch_url, "CancelPar", "mp4", video.len() as u64).await;

        let spec = MediaJobSpec {
            id: 1,
            url: watch_url,
            is_video: true,
            resolution: 1080,
            format: "mp4".into(),
            folder: out_dir.clone(),
            stem_clean: "CancelPar".into(),
            staging_dir: staging_dir.clone(),
            staging_stem: "sf_cancel_1".into(),
            selector: Some("v1".into()),
            total_est: video.len() as u64,
            parallel_plan: Some(AccelPlan::VideoSingle {
                video: StreamSpec {
                    format_id: "v1".into(),
                    url: format!("http://{addr}/video.mp4"),
                    protocol: Some("https".into()),
                    ext: Some("mp4".into()),
                    vcodec: Some("avc1.640028".into()),
                    acodec: Some("none".into()),
                    headers: Vec::new(),
                    filesize: Some(video.len() as u64),
                    filesize_approx: None,
                },
                format: "mp4".into(),
            }),
            ytdlp_bin: test_ytdlp_bin(),
            ffmpeg_bin: test_ffmpeg_bin(),
            stall_policy: StallPolicy::default(),
        };

        let st_cancel = state.clone_handle();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let _ = st_cancel.cancel(1).await;
        });

        let emit: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(|_| {});
        let res = execute_media_job(&spec, &engine, &state, cancel_rx, emit).await;
        cleanup_youtube_temp_files(&spec.staging_dir).await.unwrap();
        assert!(matches!(res, MediaJobResult::Cancelled));
        assert!(!staging_dir.exists());
        assert!(!out_dir.join("CancelPar.mp4").exists());

        srv.abort();
        engine.db.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn loopback_stall_triggers_single_ipv4_retry() {
        let root = std::env::temp_dir().join(format!("sf_loop_stall_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let (video, audio, combined) = shared_media_fixtures().await.clone();

        let (addr, _stats, srv) = spawn_loopback_server_on(
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(LoopbackRouteData {
                video: video.clone(),
                audio,
                combined,
                force_200: false,
                fail_403_after_video_chunks: None,
                rate_limit_429_once: AtomicBool::new(false),
                stall_first_video_pass: AtomicBool::new(true),
                slow_chunk_delay: None,
                redirect_target: None,
                per_conn_bps: None,
            }),
        )
        .await;

        let watch_url = format!("http://{addr}/watch.html");
        let (engine, state, out_dir, staging_dir, cancel_rx, _guard) =
            setup_test_job(&root, 1, &watch_url, "StallRetry", "mp4", video.len() as u64).await;

        let events = Arc::new(std::sync::Mutex::new(Vec::<QueueProgress>::new()));
        let events_cb = events.clone();
        let state_cb = state.clone_handle();
        let emit: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(move |id| {
            if let Some(p) = state_cb.progress().get(&id).copied() {
                events_cb.lock().unwrap().push(p);
            }
        });

        let spec = MediaJobSpec {
            id: 1,
            url: watch_url,
            is_video: true,
            resolution: 1080,
            format: "mp4".into(),
            folder: out_dir.clone(),
            stem_clean: "StallRetry".into(),
            staging_dir: staging_dir.clone(),
            staging_stem: "sf_stall_1".into(),
            selector: Some("v1".into()),
            total_est: video.len() as u64,
            parallel_plan: Some(AccelPlan::VideoSingle {
                video: StreamSpec {
                    format_id: "v1".into(),
                    url: format!("http://{addr}/video.mp4"),
                    protocol: Some("https".into()),
                    ext: Some("mp4".into()),
                    vcodec: Some("avc1.640028".into()),
                    acodec: Some("none".into()),
                    headers: Vec::new(),
                    filesize: Some(video.len() as u64),
                    filesize_approx: None,
                },
                format: "mp4".into(),
            }),
            ytdlp_bin: test_ytdlp_bin(),
            ffmpeg_bin: test_ffmpeg_bin(),
            stall_policy: StallPolicy {
                startup_grace: Duration::from_millis(80),
                low_rate_bps: 300 * 1024,
                stall_timeout: Duration::from_millis(180),
            },
        };

        let res = execute_media_job(&spec, &engine, &state, cancel_rx, emit).await;
        cleanup_youtube_temp_files(&spec.staging_dir).await.unwrap();
        assert!(matches!(res, MediaJobResult::Completed(_)));
        assert!(
            events.lock().unwrap().iter().any(|p| p.retrying),
            "expected retrying transition after IPv4 stall trigger"
        );
        assert!(out_dir.join("StallRetry.mp4").exists());

        srv.abort();
        engine.db.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn loopback_cancel_during_ffmpeg_mux_terminates_and_cleans() {
        let root = std::env::temp_dir().join(format!("sf_loop_muxcancel_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        let (_video, audio, combined) = generate_media_fixtures(&root, 1, "400k", 35).await;

        let (addr, _stats, srv) = spawn_loopback_server_on(
            std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(LoopbackRouteData {
                video: Vec::new(),
                audio: audio.clone(),
                combined,
                force_200: false,
                fail_403_after_video_chunks: None,
                rate_limit_429_once: AtomicBool::new(false),
                stall_first_video_pass: AtomicBool::new(false),
                slow_chunk_delay: None,
                redirect_target: None,
                per_conn_bps: None,
            }),
        )
        .await;

        let watch_url = format!("http://{addr}/watch.html");
        let (engine, state, out_dir, staging_dir, cancel_rx, _guard) =
            setup_test_job(&root, 1, &watch_url, "MuxCancel", "mp3", audio.len() as u64).await;

        let triggered = Arc::new(AtomicBool::new(false));
        let trig_cb = triggered.clone();
        let state_cb = state.clone_handle();
        let emit: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(move |id| {
            if state_cb
                .progress()
                .get(&id)
                .is_some_and(|p| p.muxing)
                && !trig_cb.swap(true, Ordering::SeqCst)
            {
                let sc = state_cb.clone_handle();
                tokio::spawn(async move {
                    let _ = sc.cancel(id).await;
                });
            }
        });

        let spec = MediaJobSpec {
            id: 1,
            url: watch_url,
            is_video: false,
            resolution: 1080,
            format: "mp3".into(),
            folder: out_dir.clone(),
            stem_clean: "MuxCancel".into(),
            staging_dir: staging_dir.clone(),
            staging_stem: "sf_muxc_1".into(),
            selector: Some("a1".into()),
            total_est: audio.len() as u64,
            parallel_plan: Some(AccelPlan::AudioOnly {
                audio: StreamSpec {
                    format_id: "a1".into(),
                    url: format!("http://{addr}/audio.m4a"),
                    protocol: Some("https".into()),
                    ext: Some("m4a".into()),
                    vcodec: Some("none".into()),
                    acodec: Some("mp4a.40.2".into()),
                    headers: Vec::new(),
                    filesize: Some(audio.len() as u64),
                    filesize_approx: None,
                },
                format: "mp3".into(),
            }),
            ytdlp_bin: test_ytdlp_bin(),
            ffmpeg_bin: test_ffmpeg_bin(),
            stall_policy: StallPolicy::default(),
        };

        let res = execute_media_job(&spec, &engine, &state, cancel_rx, emit).await;
        cleanup_youtube_temp_files(&spec.staging_dir).await.unwrap();
        assert!(triggered.load(Ordering::SeqCst), "muxing phase must trigger cancel");
        assert!(matches!(res, MediaJobResult::Cancelled));
        assert!(!staging_dir.exists());
        assert!(!out_dir.join("MuxCancel.mp3").exists());

        srv.abort();
        engine.db.close().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    fn median_f64(vals: &mut [f64]) -> f64 {
        vals.sort_by(|a, b| a.total_cmp(b));
        let mid = vals.len() / 2;
        if vals.len() % 2 == 1 {
            vals[mid]
        } else {
            (vals[mid - 1] + vals[mid]) / 2.0
        }
    }

    #[ignore]
    #[tokio::test]
    async fn benchmark_parallel_vs_ytdlp() {
        let root = std::env::temp_dir().join(format!("sf_bench_{}", now_ms()));
        std::fs::create_dir_all(&root).unwrap();
        // ~12+ MiB progressive MP4 payload generated once via bundled ffmpeg.
        let (video, audio, combined) = generate_media_fixtures(&root, 5, "24000k", 5).await;
        let payload_mb = combined.len() as f64 / (1024.0 * 1024.0);
        println!(
            "Benchmark fixture: combined.mp4 = {:.2} MiB ({} bytes)",
            payload_mb,
            combined.len()
        );

        for (label, per_conn_bps) in [
            ("unthrottled_loopback", None),
            ("per_stream_2.5MiBs_cdn", Some(2_500_000u64)),
        ] {
            let (addr, _stats, srv) = spawn_loopback_server_on(
                std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                Arc::new(LoopbackRouteData {
                    video: video.clone(),
                    audio: audio.clone(),
                    combined: combined.clone(),
                    force_200: false,
                    fail_403_after_video_chunks: None,
                    rate_limit_429_once: AtomicBool::new(false),
                    stall_first_video_pass: AtomicBool::new(false),
                    slow_chunk_delay: None,
                    redirect_target: None,
                    per_conn_bps,
                }),
            )
            .await;

            let runs = 3usize;
            let mut par_ms = Vec::with_capacity(runs);
            let mut par_mbps = Vec::with_capacity(runs);
            let mut ytdlp_ms = Vec::with_capacity(runs);
            let mut ytdlp_mbps = Vec::with_capacity(runs);

            for i in 0..runs {
                let run_dir_p = root.join(format!("{label}_par_{i}"));
                let watch_url = format!("http://{addr}/watch.html");
                let (engine, state, out_dir, staging_dir, cancel_rx, _guard) =
                    setup_test_job(&run_dir_p, 1, &watch_url, "BenchPar", "mp4", combined.len() as u64).await;
                let spec = MediaJobSpec {
                    id: 1,
                    url: watch_url.clone(),
                    is_video: true,
                    resolution: 1080,
                    format: "mp4".into(),
                    folder: out_dir,
                    stem_clean: "BenchPar".into(),
                    staging_dir,
                    staging_stem: format!("sf_bp_{i}"),
                    selector: Some("v1".into()),
                    total_est: combined.len() as u64,
                    parallel_plan: Some(AccelPlan::VideoSingle {
                        video: StreamSpec {
                            format_id: "v1".into(),
                            url: format!("http://{addr}/combined.mp4"),
                            protocol: Some("https".into()),
                            ext: Some("mp4".into()),
                            vcodec: Some("avc1.640028".into()),
                            acodec: Some("mp4a.40.2".into()),
                            headers: Vec::new(),
                            filesize: Some(combined.len() as u64),
                            filesize_approx: None,
                        },
                        format: "mp4".into(),
                    }),
                    ytdlp_bin: test_ytdlp_bin(),
                    ffmpeg_bin: test_ffmpeg_bin(),
                    stall_policy: StallPolicy::default(),
                };
                let t0 = Instant::now();
                let res = execute_media_job(&spec, &engine, &state, cancel_rx, Arc::new(|_| {})).await;
                let elapsed = t0.elapsed();
                cleanup_youtube_temp_files(&spec.staging_dir).await.unwrap();
                assert!(matches!(res, MediaJobResult::Completed(_)));
                let secs = elapsed.as_secs_f64();
                par_ms.push(secs * 1000.0);
                par_mbps.push(payload_mb / secs);
                engine.db.close().await;

                let run_dir_y = root.join(format!("{label}_yt_{i}"));
                let (engine_y, state_y, out_y, staging_y, cancel_y, _guard_y) =
                    setup_test_job(&run_dir_y, 1, &watch_url, "BenchYt", "mp4", combined.len() as u64).await;
                let spec_y = MediaJobSpec {
                    id: 1,
                    url: watch_url,
                    is_video: true,
                    resolution: 1080,
                    format: "mp4".into(),
                    folder: out_y,
                    stem_clean: "BenchYt".into(),
                    staging_dir: staging_y,
                    staging_stem: format!("sf_by_{i}"),
                    selector: None,
                    total_est: combined.len() as u64,
                    parallel_plan: None,
                    ytdlp_bin: test_ytdlp_bin(),
                    ffmpeg_bin: test_ffmpeg_bin(),
                    stall_policy: StallPolicy::default(),
                };
                let t1 = Instant::now();
                let res_y = execute_media_job(&spec_y, &engine_y, &state_y, cancel_y, Arc::new(|_| {})).await;
                let elapsed_y = t1.elapsed();
                cleanup_youtube_temp_files(&spec_y.staging_dir).await.unwrap();
                assert!(matches!(res_y, MediaJobResult::Completed(_)));
                let secs_y = elapsed_y.as_secs_f64();
                ytdlp_ms.push(secs_y * 1000.0);
                ytdlp_mbps.push(payload_mb / secs_y);
                engine_y.db.close().await;
            }

            let med_par_ms = median_f64(&mut par_ms);
            let med_par_mbs = median_f64(&mut par_mbps);
            let med_yt_ms = median_f64(&mut ytdlp_ms);
            let med_yt_mbs = median_f64(&mut ytdlp_mbps);
            println!(
                "[{label}] Parallel median: {:.1} ms ({:.2} MiB/s / {:.1} Mbps) | yt-dlp median: {:.1} ms ({:.2} MiB/s / {:.1} Mbps) | speedup: {:.2}x",
                med_par_ms,
                med_par_mbs,
                med_par_mbs * 8.0 * 1.048576,
                med_yt_ms,
                med_yt_mbs,
                med_yt_mbs * 8.0 * 1.048576,
                med_yt_ms / med_par_ms,
            );
            srv.abort();
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
