use anyhow::{bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    sync::watch,
};

use crate::engine::{telemetry::Snapshot, Engine};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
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
                "Timed out after 15 seconds while fetching YouTube video details."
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
}

// Sample byte deltas at the IPC cadence. Smoothing uses elapsed time so it
// behaves the same across stream boundaries and irregular progress reports.
struct RateMeter {
    at: Instant,
    bytes: u64,
    smoothed: f64,
}

impl RateMeter {
    fn sample(&mut self, now: Instant, p: &ProgressNormalizer) -> QueueProgress {
        let elapsed = now.duration_since(self.at).as_secs_f64();
        let received = p.received();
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
        let muxing = p.stage == DownloadStage::Muxing;
        let total =
            (p.combined_total > 0 && p.combined_total >= received).then_some(p.combined_total);
        let eta_secs = total
            .filter(|_| !muxing && self.smoothed >= 1.0)
            .map(|t| ((t - received) as f64 / self.smoothed).ceil() as u64);
        QueueProgress {
            percent: p.percent,
            received,
            total,
            eta_secs,
            muxing,
        }
    }
}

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
    pub video_options: Vec<YouTubeVideoOption>,
    pub audio_options: Vec<YouTubeAudioOption>,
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
    let path_env = std::env::var_os("PATH")?;
    std::env::split_paths(&path_env)
        .map(|dir| dir.join(&filename))
        .find(|candidate| candidate.is_file())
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

fn spawn_hidden_command(binary: &Path) -> Command {
    let mut cmd = Command::new(binary);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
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
                    let _ = libc::killpg(pgid, libc::SIGKILL);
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
    vec![
        "--extractor-args".to_string(),
        YOUTUBE_EXTRACTOR_ARGS.to_string(),
        "--ignore-config".to_string(),
        "-J".to_string(),
        "--no-playlist".to_string(),
        "--no-warnings".to_string(),
        "--skip-download".to_string(),
        url.to_string(),
    ]
}

fn build_download_args(
    url: &str,
    ffmpeg_bin: &Path,
    is_video: bool,
    resolution: u32,
    format: &str,
    template: &str,
    selected: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "--extractor-args".to_string(),
        YOUTUBE_EXTRACTOR_ARGS.to_string(),
        "--ignore-config".to_string(),
        "--no-colors".to_string(),
        "--retries".to_string(),
        "5".to_string(),
        "--fragment-retries".to_string(),
        "5".to_string(),
        "--retry-sleep".to_string(),
        "linear=1::2".to_string(),
        "--concurrent-fragments".to_string(),
        "4".to_string(),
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
    ];
    if is_video {
        let selector =
            format!("bestvideo[height<={resolution}]+bestaudio/best[height<={resolution}]");
        args.push("-f".to_string());
        args.push(selected.map(str::to_owned).unwrap_or(selector));
        args.extend(["--remux-video".into(), format.to_owned()]);
        args.push("--merge-output-format".to_string());
        args.push(format.to_string());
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

fn build_probe_options(
    formats: &[RawFormat],
    duration_secs: Option<f64>,
) -> (Vec<YouTubeVideoOption>, Vec<YouTubeAudioOption>) {
    let has_video = |f: &&RawFormat| f.vcodec.as_deref().is_some_and(|c| c != "none");
    let has_audio = |f: &&RawFormat| f.acodec.as_deref().is_some_and(|c| c != "none");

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
            .filter(|f| has_video(f) && f.height.is_some_and(|h| h <= target_h))
            .collect();
        let max_candidate_h = candidates.iter().filter_map(|f| f.height).max()?;
        let at_top_height: Vec<&RawFormat> = candidates
            .into_iter()
            .filter(|f| f.height == Some(max_candidate_h))
            .collect();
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
            .filter(|f| f.ext.as_deref() == Some(prefer_ext) && !has_audio(f))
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

    let audio_options = vec![
        YouTubeAudioOption {
            format: "mp3".to_string(),
            selector: mp4_audio.and_then(|f| f.format_id.clone()),
            transfer_bytes: best_mp4_audio,
            label: "MP3".to_string(),
            quality: "320 kbps".to_string(),
            estimated_bytes: dur_u64.map(|d| d * 320_000 / 8).or(best_mp4_audio),
        },
        YouTubeAudioOption {
            format: "m4a".to_string(),
            selector: mp4_audio.and_then(|f| f.format_id.clone()),
            transfer_bytes: best_mp4_audio,
            label: "M4A".to_string(),
            quality: "AAC High".to_string(),
            estimated_bytes: best_mp4_audio.or_else(|| dur_u64.map(|d| d * 192_000 / 8)),
        },
        YouTubeAudioOption {
            format: "opus".to_string(),
            selector: webm_audio.and_then(|f| f.format_id.clone()),
            transfer_bytes: best_webm_audio,
            label: "OPUS".to_string(),
            quality: "Original".to_string(),
            estimated_bytes: best_webm_audio.or_else(|| dur_u64.map(|d| d * 160_000 / 8)),
        },
        YouTubeAudioOption {
            format: "wav".to_string(),
            selector: mp4_audio.and_then(|f| f.format_id.clone()),
            transfer_bytes: best_mp4_audio,
            label: "WAV".to_string(),
            quality: "Lossless PCM".to_string(),
            estimated_bytes: dur_u64.map(|d| d * 176_400),
        },
    ];

    (video_options, audio_options)
}

fn parse_ytdlp_json(
    url: &str,
    json_bytes: &[u8],
    default_output_dir: String,
) -> Result<(YouTubeProbe, Option<String>)> {
    let raw: RawProbe =
        serde_json::from_slice(json_bytes).context("Could not read YouTube media metadata.")?;
    let title = raw
        .title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "YouTube Video".to_string());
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
    });
    let (video_options, audio_options) = build_probe_options(&formats, raw.duration);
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

    Ok((
        YouTubeProbe {
            url: url.to_string(),
            title,
            uploader,
            duration_seconds,
            duration_text,
            thumbnail_data_url: None,
            default_output_dir,
            video_options,
            audio_options,
        },
        thumb_url,
    ))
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

#[tauri::command]
pub async fn probe_youtube_media(app: AppHandle, url: String) -> Result<YouTubeProbe, String> {
    let normalized = normalize_youtube_url(&url).map_err(|e| format!("{e:#}"))?;
    let state = app.state::<YoutubeState>();
    let (mut cancel, _guard) = state.register(0)?;
    let ytdlp = ensure_sidecar(&app, "yt-dlp", &mut cancel)
        .await
        .map_err(|e| e.to_string())?;
    let default_dir = crate::space::configured_save_dir(&app, &app.state::<Engine>().db)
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
            return Err(YouTubeError::TimedOut.to_string());
        }
    },
    };

    let status = status_res.map_err(|e| format!("Could not read yt-dlp output: {e}"))?;
    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr_bytes);
        return Err(classify_ytdlp_error(&stderr_text).to_string());
    }

    let (mut probe, thumb_url) =
        parse_ytdlp_json(&normalized, &stdout_bytes, default_dir).map_err(|e| format!("{e:#}"))?;
    if let Some(turl) = thumb_url {
        probe.thumbnail_data_url = tokio::select! {
            image = fetch_thumbnail_data_url(&turl) => image,
            _ = cancel.changed() => return Err("SignalField is closing.".into()),
        };
    }
    Ok(probe)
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

#[tauri::command]
pub async fn enqueue_youtube_download(
    app: AppHandle,
    e: State<'_, Engine>,
    yt: State<'_, YoutubeState>,
    request: YouTubeDownloadRequest,
) -> Result<i64, String> {
    let url = normalize_youtube_url(&request.url).map_err(|err| format!("{err:#}"))?;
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

    let stem_title = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("YouTube Download");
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
    let (mut cancel_rx, done_guard) = yt.register(id)?;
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

    sqlx::query("INSERT INTO downloads(id,source_url,display_name,destination_path,part_path,total_bytes,accepts_ranges,etag,last_modified,connections,budget_bytes,created_ms,updated_ms,category,replace_stamp,connection_mode,expected_hash,open_ended,auto_connections) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)")
        .bind(id)
        .bind(&url)
        .bind(&display_name)
        .bind(dest.to_str().ok_or("Invalid destination path")?)
        .bind(part.to_str().ok_or("Invalid staging path")?)
        .bind(total_est)
        .bind(false)
        .bind(Option::<String>::None)
        .bind(Option::<String>::None)
        .bind(4i64)
        .bind(Option::<i64>::None)
        .bind(created)
        .bind(created)
        .bind(category)
        .bind(Option::<String>::None)
        .bind("single")
        .bind("")
        .bind(total_est.is_none())
        .bind(false)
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

    let resolution = request.resolution.unwrap_or(1080);
    let engine = e.inner().clone();
    let app_handle = app.clone();
    let ytdlp_bin = ytdlp.clone();
    let ffmpeg_bin = ffmpeg.clone();
    let staging_stem = format!("sf_media_{id}");

    tokio::spawn(async move {
        let _done_guard = done_guard;
        let state = app_handle.state::<YoutubeState>();
        let template = format!("{staging_stem}.%(ext)s");

        let mut cmd = spawn_hidden_command(&ytdlp_bin);
        cmd.current_dir(&staging_dir);
        apply_js_runtime(&mut cmd);
        cmd.args(build_download_args(
            &url,
            &ffmpeg_bin,
            is_video,
            resolution,
            &format,
            &template,
            selector.as_deref(),
        ));

        let started = Instant::now();
        (engine.telemetry_sink)(&Snapshot {
            id,
            protocol: "yt-dlp / ffmpeg",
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
                let _ = cleanup_youtube_temp_files(&staging_dir).await;
                let msg = if err.kind() == std::io::ErrorKind::NotFound {
                    YouTubeError::EngineMissing("yt-dlp".to_string()).to_string()
                } else {
                    format!("Could not start yt-dlp: {err}")
                };
                let _ = sqlx::query(
                    "UPDATE downloads SET status='failed', error=?, updated_ms=? WHERE id=?",
                )
                .bind(msg)
                .bind(now_ms())
                .bind(id)
                .execute(&engine.db)
                .await;
                drop(_done_guard);
                let _ = app_handle.emit("dashboard-changed", id);
                return;
            }
        };

        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
        let mut stderr = BufReader::new(child.stderr.take().expect("piped stderr")).lines();
        let (mut out_open, mut err_open) = (true, true);
        let mut diagnostic = String::new();
        let mut progress = ProgressNormalizer::new(is_video, total_est.unwrap_or(0) as u64);
        let mut heartbeat = tokio::time::interval(Duration::from_millis(300));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut meter = RateMeter {
            at: started,
            bytes: 0,
            smoothed: 0.0,
        };
        let mut dirty = false;
        let mut cancelled = false;
        let result: Result<()> = async {
            loop {
                tokio::select! {
                    biased;
                    _ = cancel_rx.changed() => {
                        cancelled = true;
                        terminate_and_reap_child(&mut child).await;
                        break;
                    }
                    status = child.wait(), if !out_open && !err_open => {
                        if !status?.success() {
                            return Err(classify_ytdlp_error(&diagnostic).into());
                        }
                        let staged = staging_dir.join(format!("{staging_stem}.{format}"));
                        finish_download(&engine.db, id, &staged, &folder, &stem_clean, &format,
                            i64::try_from(progress.received())?).await?;
                        break;
                    }
                    _ = heartbeat.tick() => {
                        let display = meter.sample(Instant::now(), &progress);
                        state.set_progress(id, display);
                        if dirty {
                            sync_youtube_db_progress(&engine.db, id, i64::try_from(progress.received())?,
                                i64::try_from(progress.combined_total)?).await?;
                            let _ = app_handle.emit("dashboard-changed", id);
                            dirty = false;
                        }
                        (engine.telemetry_sink)(&Snapshot {
                            id, protocol: if progress.stage == DownloadStage::Muxing { "ffmpeg mux" } else { "yt-dlp / ffmpeg" },
                            ips: 1, active: 1, stolen: 0, recycled: 0, depth: 1,
                            received: progress.received(), elapsed_ms: started.elapsed().as_millis().max(1) as u64,
                        });
                    }
                    line = stdout.next_line(), if out_open => match line? {
                        Some(line) => dirty |= progress.apply(&parse_ytdlp_progress_line(&line)).is_some(),
                        None => out_open = false,
                    },
                    line = stderr.next_line(), if err_open => match line? {
                        Some(line) => {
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
                        None => err_open = false,
                    },
                }
            }
            Ok(())
        }.await;
        if result.is_err() && child.id().is_some() {
            terminate_and_reap_child(&mut child).await;
        }
        let cleanup = cleanup_youtube_temp_files(&staging_dir).await;
        if let Err(err) = &cleanup {
            eprintln!("YouTube staging cleanup failed for job {id}: {err}");
        }
        (engine.telemetry_sink)(&Snapshot {
            id,
            protocol: "yt-dlp / ffmpeg",
            ips: 1,
            active: 0,
            stolen: 0,
            recycled: 0,
            depth: 0,
            received: progress.received(),
            elapsed_ms: started.elapsed().as_millis().max(1) as u64,
        });
        if cancelled {
            let _ = sync_youtube_db_progress(&engine.db, id, 0, total_est.unwrap_or(0)).await;
            let _ = sqlx::query("UPDATE downloads SET status='paused',updated_ms=? WHERE id=?")
                .bind(now_ms())
                .bind(id)
                .execute(&engine.db)
                .await;
        } else if let Err(err) = result {
            let _ = sync_youtube_db_progress(
                &engine.db,
                id,
                progress.received() as i64,
                progress.combined_total as i64,
            )
            .await;
            let _ =
                sqlx::query("UPDATE downloads SET status='failed',error=?,updated_ms=? WHERE id=?")
                    .bind(err.to_string())
                    .bind(now_ms())
                    .bind(id)
                    .execute(&engine.db)
                    .await;
        } else {
            engine.completion_ready.notify_one();
        }

        drop(_done_guard);
        let _ = app_handle.emit("dashboard-changed", id);
    });

    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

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
        assert_eq!(PROBE_TIMEOUT, Duration::from_secs(15));

        let probe_args = build_probe_args("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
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
}
