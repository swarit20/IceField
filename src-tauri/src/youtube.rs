use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{watch, Mutex},
};

use crate::engine::{telemetry::Snapshot, Engine};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const THUMB_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_THUMB_BYTES: usize = 2 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const YOUTUBE_EXTRACTOR_ARGS: &str = "youtube:player_client=tv,web_embedded,mweb,web";
const SF_PROG_DOWNLOAD_TEMPLATE: &str = "download:SF_PROG:%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(info.vcodec)s|%(info.acodec)s";
const SF_PROG_POSTPROCESS_TEMPLATE: &str = "postprocess:SF_POST:%(progress.status)s|%(info.vcodec)s|%(info.acodec)s";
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
                "Could not prepare built-in media engine ({bin}). Check your internet connection and retry."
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
    if lower.contains("ffmpeg not found")
        || lower.contains("ffmpeg is not installed")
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

    let hint = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with("ERROR:"))
        .or_else(|| {
            stderr
                .lines()
                .rev()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with("WARNING:"))
        })
        .unwrap_or("yt-dlp failed to process this video.");
    YouTubeError::CommandFailed(hint.to_string())
}

struct YoutubeJob {
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
}

pub struct JobCompletionGuard {
    done_tx: watch::Sender<bool>,
}

impl Drop for JobCompletionGuard {
    fn drop(&mut self) {
        let _ = self.done_tx.send(true);
    }
}

#[derive(Default)]
pub struct YoutubeState {
    jobs: Mutex<HashMap<i64, YoutubeJob>>,
}

impl YoutubeState {
    pub async fn register(&self, id: i64) -> (watch::Receiver<bool>, JobCompletionGuard) {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);
        self.jobs
            .lock()
            .await
            .insert(id, YoutubeJob { cancel_tx, done_rx });
        (cancel_rx, JobCompletionGuard { done_tx })
    }

    pub async fn cancel(&self, id: i64) -> bool {
        let job = self.jobs.lock().await.remove(&id);
        let Some(mut job) = job else {
            return false;
        };
        let _ = job.cancel_tx.send(true);
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            job.done_rx.wait_for(|&done| done),
        )
        .await;
        true
    }

    pub async fn unregister(&self, id: i64) {
        self.jobs.lock().await.remove(&id);
    }
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeVideoOption {
    pub height: u32,
    pub label: String,
    pub mp4_bytes: Option<u64>,
    pub webm_bytes: Option<u64>,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeAudioOption {
    pub format: String,
    pub label: String,
    pub quality: String,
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
        status: String,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        total_bytes_estimate: Option<u64>,
        speed_bps: Option<u64>,
        vcodec: Option<String>,
        acodec: Option<String>,
    },
    PostProcess {
        status: String,
    },
}

#[derive(Debug, PartialEq)]
enum ParsedLine {
    Destination,
    SfProg(SfProgKind),
    Progress {
        percent: f64,
        phase_total_bytes: u64,
        speed_bps: Option<u64>,
    },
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
    let host = parsed
        .host_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    let path = parsed.path();
    let valid_watch = match host.as_str() {
        "youtu.be" => {
            let slug = path.trim_matches('/');
            !slug.is_empty() && !slug.contains('/')
        }
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            if path == "/watch" {
                parsed
                    .query_pairs()
                    .any(|(k, v)| k == "v" && !v.trim().is_empty())
            } else {
                path.starts_with("/shorts/")
                    .then(|| path.trim_start_matches("/shorts/").trim_matches('/'))
                    .is_some_and(|id| !id.is_empty())
                    || path
                        .starts_with("/live/")
                        .then(|| path.trim_start_matches("/live/").trim_matches('/'))
                        .is_some_and(|id| !id.is_empty())
            }
        }
        _ => false,
    };
    if !valid_watch {
        bail!("Paste a direct YouTube, Shorts, or YouTube Music video link.");
    }
    Ok(trimmed.to_string())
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
            out.push(dir.join(&plain));
        }
    }
    out
}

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

pub fn resolve_sidecar(
    app: &AppHandle,
    base_name: &str,
) -> std::result::Result<PathBuf, YouTubeError> {
    resolve_from_paths(sidecar_candidates(app, base_name), base_name)
}

static SIDECAR_BOOTSTRAP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn sidecar_bootstrap_url(base_name: &str) -> Option<&'static str> {
    match base_name {
        "yt-dlp" => {
            #[cfg(windows)]
            {
                Some("https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe")
            }
            #[cfg(target_os = "macos")]
            {
                Some("https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos")
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                Some("https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp")
            }
        }
        "ffmpeg" => {
            #[cfg(all(windows, target_arch = "x86_64"))]
            {
                Some("https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip")
            }
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            {
                None
            }
        }
        _ => None,
    }
}

async fn download_to_file(url: &str, dest_part: &Path) -> Result<()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(180))
        .build()?;
    let mut response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "SignalField-MediaBootstrap")
        .send()
        .await?
        .error_for_status()?;
    let mut file = tokio::fs::File::create(dest_part).await?;
    while let Some(chunk) = response.chunk().await? {
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    Ok(())
}

#[cfg(windows)]
async fn extract_ffmpeg_from_zip(zip_path: &Path, dest_part: &Path) -> Result<()> {
    let script = concat!(
        "Add-Type -AssemblyName System.IO.Compression.FileSystem;",
        "$arch=[System.IO.Compression.ZipFile]::OpenRead($env:SF_ZIP_PATH);",
        "try{",
        "$entry=$arch.Entries | Where-Object { $_.FullName -match '(^|/)bin/ffmpeg\\.exe$' } | Select-Object -First 1;",
        "if(-not $entry){ throw 'ffmpeg.exe not found in archive'; }",
        "[System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry,$env:SF_OUT_PATH,$true);",
        "}finally{$arch.Dispose();}"
    );
    let mut cmd = spawn_hidden_command(Path::new("powershell.exe"));
    cmd.env("SF_ZIP_PATH", zip_path)
        .env("SF_OUT_PATH", dest_part)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ]);
    let output = tokio::time::timeout(Duration::from_secs(90), cmd.output())
        .await
        .map_err(|_| anyhow!("Timed out extracting built-in ffmpeg"))??;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("Failed extracting built-in ffmpeg: {}", stderr.trim());
    }
    Ok(())
}

pub async fn ensure_sidecar(
    app: &AppHandle,
    base_name: &str,
) -> std::result::Result<PathBuf, YouTubeError> {
    if let Ok(found) = resolve_sidecar(app, base_name) {
        return Ok(found);
    }
    let lock = SIDECAR_BOOTSTRAP_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().await;
    if let Ok(found) = resolve_sidecar(app, base_name) {
        return Ok(found);
    }

    let Some(download_url) = sidecar_bootstrap_url(base_name) else {
        return Err(YouTubeError::EngineMissing(base_name.to_string()));
    };
    let Ok(app_data_dir) = app.path().app_data_dir() else {
        return Err(YouTubeError::EngineMissing(base_name.to_string()));
    };
    let bin_dir = app_data_dir.join("bin");
    if tokio::fs::create_dir_all(&bin_dir).await.is_err() {
        return Err(YouTubeError::EngineMissing(base_name.to_string()));
    }

    let final_path = bin_dir.join(format!("{base_name}{}", exe_suffix()));
    let part_path = bin_dir.join(format!("{base_name}{}.part", exe_suffix()));
    let _ = tokio::fs::remove_file(&part_path).await;

    if base_name == "ffmpeg" {
        #[cfg(windows)]
        {
            let zip_part = bin_dir.join("ffmpeg-bootstrap.zip.part");
            let _ = tokio::fs::remove_file(&zip_part).await;
            println!("[SignalField Media] Bootstrapping built-in ffmpeg into {}", bin_dir.display());
            if let Err(err) = download_to_file(download_url, &zip_part).await {
                eprintln!("[SignalField Media] Failed downloading ffmpeg: {err}");
                let _ = tokio::fs::remove_file(&zip_part).await;
                return Err(YouTubeError::EngineMissing(base_name.to_string()));
            }
            if let Err(err) = extract_ffmpeg_from_zip(&zip_part, &part_path).await {
                eprintln!("[SignalField Media] Failed extracting ffmpeg: {err}");
                let _ = tokio::fs::remove_file(&zip_part).await;
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(YouTubeError::EngineMissing(base_name.to_string()));
            }
            let _ = tokio::fs::remove_file(&zip_part).await;
        }
        #[cfg(not(windows))]
        {
            return Err(YouTubeError::EngineMissing(base_name.to_string()));
        }
    } else {
        println!("[SignalField Media] Bootstrapping built-in {base_name} into {}", bin_dir.display());
        if let Err(err) = download_to_file(download_url, &part_path).await {
            eprintln!("[SignalField Media] Failed downloading {base_name}: {err}");
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(YouTubeError::EngineMissing(base_name.to_string()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&part_path, std::fs::Permissions::from_mode(0o755));
        }
    }

    if let Err(err) = tokio::fs::rename(&part_path, &final_path).await {
        eprintln!("[SignalField Media] Failed finalizing {base_name}: {err}");
        let _ = tokio::fs::remove_file(&part_path).await;
        return Err(YouTubeError::EngineMissing(base_name.to_string()));
    }
    println!("[SignalField Media] Built-in {base_name} ready at {}", final_path.display());
    Ok(final_path)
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
                    let _ = libc::killpg(pgid, libc::SIGTERM);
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
) -> Vec<String> {
    let mut args = vec![
        "--extractor-args".to_string(),
        YOUTUBE_EXTRACTOR_ARGS.to_string(),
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
            format!("bestvideo[height<={resolution}]+bestaudio/best[height<={resolution}]/best");
        args.push("-f".to_string());
        args.push(selector);
        args.push("--merge-output-format".to_string());
        args.push(format.to_string());
    } else {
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

    let best_audio_bytes = |prefer_ext: Option<&str>| -> Option<u64> {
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
        preferred
            .or_else(|| {
                audio_only
                    .into_iter()
                    .max_by(|a, b| {
                        a.abr
                            .or(a.tbr)
                            .unwrap_or(0.0)
                            .total_cmp(&b.abr.or(b.tbr).unwrap_or(0.0))
                    })
            })
            .and_then(|f| estimate_stream_bytes(f, duration_secs))
    };

    let best_mp4_audio = best_audio_bytes(Some("m4a"));
    let best_webm_audio = best_audio_bytes(Some("webm"));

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

    let estimate_for_container = |target_h: u32, prefer_ext: &str, audio_bytes: Option<u64>| -> Option<u64> {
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
            .or_else(|| {
                at_top_height
                    .into_iter()
                    .max_by(|a, b| rank_format(&a, &b))
            })?;
        let base = estimate_stream_bytes(chosen, duration_secs)?;
        if has_audio(&chosen) {
            Some(base)
        } else {
            Some(base + audio_bytes.unwrap_or(0))
        }
    };

    let video_options = buckets
        .into_iter()
        .map(|(height, label)| YouTubeVideoOption {
            height,
            label: label.to_string(),
            mp4_bytes: estimate_for_container(height, "mp4", best_mp4_audio),
            webm_bytes: estimate_for_container(height, "webm", best_webm_audio),
        })
        .collect();

    let dur_u64 = duration_secs
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| d.round() as u64);

    let audio_options = vec![
        YouTubeAudioOption {
            format: "mp3".to_string(),
            label: "MP3".to_string(),
            quality: "320 kbps".to_string(),
            estimated_bytes: dur_u64.map(|d| d * 320_000 / 8).or(best_mp4_audio),
        },
        YouTubeAudioOption {
            format: "m4a".to_string(),
            label: "M4A".to_string(),
            quality: "AAC High".to_string(),
            estimated_bytes: best_mp4_audio.or_else(|| dur_u64.map(|d| d * 192_000 / 8)),
        },
        YouTubeAudioOption {
            format: "opus".to_string(),
            label: "OPUS".to_string(),
            quality: "Original".to_string(),
            estimated_bytes: best_webm_audio.or_else(|| dur_u64.map(|d| d * 160_000 / 8)),
        },
        YouTubeAudioOption {
            format: "wav".to_string(),
            label: "WAV".to_string(),
            quality: "Lossless PCM".to_string(),
            estimated_bytes: dur_u64.map(|d| d * 176_400),
        },
    ];

    (video_options, audio_options)
}

fn parse_ytdlp_json(url: &str, json_bytes: &[u8], default_output_dir: String) -> Result<(YouTubeProbe, Option<String>)> {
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
    let formats = raw.formats.unwrap_or_default();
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
    let mut response = client.get(parsed).send().await.ok()?.error_for_status().ok()?;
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

async fn read_pipe_capped(
    pipe: Option<impl tokio::io::AsyncRead + Unpin>,
    cap: usize,
) -> Vec<u8> {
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
    let ytdlp = ensure_sidecar(&app, "yt-dlp").await.map_err(|e| e.to_string())?;
    let prefetch_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = ensure_sidecar(&prefetch_app, "ffmpeg").await;
    });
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
    let (stdout_bytes, stderr_bytes, status_res) =
        match tokio::time::timeout(PROBE_TIMEOUT, async {
            tokio::join!(
                read_pipe_capped(stdout, 16 * 1024 * 1024),
                read_pipe_capped(stderr, MAX_STDERR_BYTES),
                child.wait(),
            )
        })
        .await
        {
            Ok(res) => res,
            Err(_) => {
                terminate_and_reap_child(&mut child).await;
                return Err(YouTubeError::TimedOut.to_string());
            }
        };

    let status = status_res.map_err(|e| format!("Could not read yt-dlp output: {e}"))?;
    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr_bytes);
        return Err(classify_ytdlp_error(&stderr_text).to_string());
    }

    let (mut probe, thumb_url) =
        parse_ytdlp_json(&normalized, &stdout_bytes, default_dir).map_err(|e| format!("{e:#}"))?;
    if let Some(turl) = thumb_url {
        probe.thumbnail_data_url = fetch_thumbnail_data_url(&turl).await;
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

fn parse_ytdlp_opt_u64(raw: &str) -> Option<u64> {
    let t = raw.trim();
    if t.is_empty()
        || t.eq_ignore_ascii_case("na")
        || t.eq_ignore_ascii_case("none")
        || t.eq_ignore_ascii_case("null")
    {
        return None;
    }
    if let Ok(v) = t.parse::<u64>() {
        return Some(v);
    }
    let f: f64 = t.parse().ok()?;
    if f.is_finite() && f >= 0.0 {
        Some(f.round() as u64)
    } else {
        None
    }
}

fn parse_ytdlp_opt_codec(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty()
        || t.eq_ignore_ascii_case("na")
        || t.eq_ignore_ascii_case("none")
        || t.eq_ignore_ascii_case("null")
    {
        None
    } else {
        Some(t.to_string())
    }
}

fn parse_sf_prog_line(payload: &str) -> Option<SfProgKind> {
    let parts: Vec<&str> = payload.split('|').collect();
    let head = parts.first()?.trim();
    if head.eq_ignore_ascii_case("postprocess") {
        let status = parts
            .get(1)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "started".to_string());
        return Some(SfProgKind::PostProcess { status });
    }
    if parts.len() < 3 {
        return None;
    }
    let status = head.to_ascii_lowercase();
    let downloaded_bytes = parts.get(1).and_then(|s| parse_ytdlp_opt_u64(s)).unwrap_or(0);
    let total_bytes = parts.get(2).and_then(|s| parse_ytdlp_opt_u64(s));
    let total_bytes_estimate = parts.get(3).and_then(|s| parse_ytdlp_opt_u64(s));
    let speed_bps = parts.get(4).and_then(|s| parse_ytdlp_opt_u64(s));
    let vcodec = parts.get(5).and_then(|s| parse_ytdlp_opt_codec(s));
    let acodec = parts.get(6).and_then(|s| parse_ytdlp_opt_codec(s));
    Some(SfProgKind::Download {
        status,
        downloaded_bytes,
        total_bytes,
        total_bytes_estimate,
        speed_bps,
        vcodec,
        acodec,
    })
}

fn parse_ytdlp_progress_line(line: &str) -> ParsedLine {
    let trimmed = line.trim();
    if let Some(payload) = trimmed.strip_prefix("SF_POST:") {
        let status = payload
            .split('|')
            .next()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "started".to_string());
        return ParsedLine::SfProg(SfProgKind::PostProcess { status });
    }
    if let Some(payload) = trimmed.strip_prefix("SF_PROG:") {
        return parse_sf_prog_line(payload)
            .map(ParsedLine::SfProg)
            .unwrap_or(ParsedLine::Other);
    }
    if trimmed.starts_with("[Merger]")
        || trimmed.starts_with("[ExtractAudio]")
        || trimmed.starts_with("[VideoRemuxer]")
        || trimmed.starts_with("[VideoConvertor]")
        || trimmed.starts_with("[Fixup")
    {
        return ParsedLine::PostProcessing;
    }
    if trimmed.starts_with("[download] Destination:") {
        return ParsedLine::Destination;
    }
    if !trimmed.starts_with("[download]") {
        return ParsedLine::Other;
    }
    let rest = trimmed.trim_start_matches("[download]").trim();
    let Some(pct_idx) = rest.find("% of") else {
        return ParsedLine::Other;
    };
    let Ok(percent) = rest[..pct_idx].trim().parse::<f64>() else {
        return ParsedLine::Other;
    };
    let after_of = rest[pct_idx + "% of".len()..].trim_start();
    let after_of = after_of.trim_start_matches('~').trim_start();
    let size_token = after_of.split_whitespace().next().unwrap_or("");
    let Some(phase_total_bytes) = parse_size_token(size_token) else {
        return ParsedLine::Other;
    };
    let speed_bps = rest.split(" at ").nth(1).and_then(|s| {
        let speed_part = s.split_whitespace().next().unwrap_or("");
        speed_part.strip_suffix("/s").and_then(parse_size_token)
    });
    ParsedLine::Progress {
        percent: percent.clamp(0.0, 100.0),
        phase_total_bytes,
        speed_bps,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadStage {
    Video,
    Audio,
    Muxing,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ProgressUpdate {
    normalized_percent: f64,
    received_bytes: u64,
    db_total_bytes: u64,
    db_downloaded_bytes: u64,
    stage: DownloadStage,
    stage_changed: bool,
}

#[derive(Debug)]
struct ProgressNormalizer {
    expect_video: bool,
    stage: DownloadStage,
    download_phase_index: usize,
    video_finished: bool,
    completed_bytes: u64,
    phase_downloaded: u64,
    phase_total: u64,
    max_received: u64,
    max_percent: f64,
    known_video_total: Option<u64>,
    known_audio_total: Option<u64>,
    fallback_total_est: u64,
}

impl ProgressNormalizer {
    fn new(expect_video: bool, fallback_total_est: u64) -> Self {
        Self {
            expect_video,
            stage: if expect_video {
                DownloadStage::Video
            } else {
                DownloadStage::Audio
            },
            download_phase_index: 0,
            video_finished: false,
            completed_bytes: 0,
            phase_downloaded: 0,
            phase_total: 0,
            max_received: 0,
            max_percent: 0.0,
            known_video_total: None,
            known_audio_total: None,
            fallback_total_est,
        }
    }

    fn map_stage_percent(&self, stage: DownloadStage, ratio: f64) -> f64 {
        let clamped = ratio.clamp(0.0, 1.0);
        match stage {
            DownloadStage::Video => clamped * 82.0,
            DownloadStage::Audio => {
                if self.expect_video {
                    82.0 + clamped * 13.0
                } else {
                    clamped * 95.0
                }
            }
            DownloadStage::Muxing => 95.0 + clamped * 5.0,
        }
    }

    fn build_update(&self, stage_changed: bool) -> ProgressUpdate {
        let actual_from_phases = match (self.known_video_total, self.known_audio_total) {
            (Some(v), Some(a)) => v.saturating_add(a),
            (Some(v), None) => v,
            (None, Some(a)) => a,
            (None, None) => self.fallback_total_est,
        };
        let db_total_bytes = actual_from_phases.max(self.max_received);
        let db_downloaded_bytes = self.max_received.min(db_total_bytes);
        ProgressUpdate {
            normalized_percent: self.max_percent,
            received_bytes: self.max_received,
            db_total_bytes,
            db_downloaded_bytes,
            stage: self.stage,
            stage_changed,
        }
    }

    fn flush_phase(&mut self) {
        if self.phase_downloaded > 0 || self.phase_total > 0 {
            self.completed_bytes = self.completed_bytes.saturating_add(self.phase_downloaded);
            self.phase_downloaded = 0;
            self.phase_total = 0;
            self.download_phase_index += 1;
        }
    }

    fn apply(&mut self, parsed: &ParsedLine) -> Option<ProgressUpdate> {
        match parsed {
            ParsedLine::Destination => {
                self.flush_phase();
                if self.expect_video
                    && self.download_phase_index >= 1
                    && self.stage == DownloadStage::Video
                {
                    self.video_finished = true;
                    self.stage = DownloadStage::Audio;
                }
                None
            }
            ParsedLine::SfProg(SfProgKind::Download {
                status,
                downloaded_bytes,
                total_bytes,
                total_bytes_estimate,
                vcodec,
                acodec,
                ..
            }) => {
                let prev_stage = self.stage;
                let has_v = vcodec.is_some();
                let has_a = acodec.is_some();
                let finished = status.eq_ignore_ascii_case("finished");
                if self.stage != DownloadStage::Muxing {
                    let stream_restarted = self.phase_downloaded > 0
                        && *downloaded_bytes < self.phase_downloaded;
                    let inferred = if !self.expect_video {
                        DownloadStage::Audio
                    } else if self.stage == DownloadStage::Audio || self.video_finished {
                        DownloadStage::Audio
                    } else if !has_v && has_a {
                        DownloadStage::Audio
                    } else if stream_restarted || self.download_phase_index >= 1 {
                        DownloadStage::Audio
                    } else {
                        DownloadStage::Video
                    };
                    if prev_stage == DownloadStage::Video
                        && inferred == DownloadStage::Audio
                        && (self.phase_downloaded > 0 || self.phase_total > 0)
                    {
                        self.flush_phase();
                    }
                    self.stage = inferred;
                }

                let exact_total = total_bytes.filter(|&t| t > 0);
                let est_total = total_bytes_estimate.filter(|&t| t > 0);
                let phase_denom = exact_total.or(est_total);
                if let Some(t) = phase_denom {
                    self.phase_total = self.phase_total.max(t);
                }
                self.phase_downloaded = self.phase_downloaded.max(*downloaded_bytes);
                let cumulative = self.completed_bytes.saturating_add(self.phase_downloaded);
                self.max_received = self.max_received.max(cumulative);

                let denom = exact_total
                    .or_else(|| est_total.map(|e| e.max(self.phase_total)))
                    .or((self.phase_total > 0).then_some(self.phase_total));
                let ratio = if finished {
                    1.0
                } else if let Some(d) = denom.filter(|&d| d > 0) {
                    let raw = (*downloaded_bytes as f64 / d as f64).clamp(0.0, 1.0);
                    if exact_total.is_some() {
                        raw.min(0.999)
                    } else {
                        // Never let an early low total_bytes_estimate pin progress to 100% of stage.
                        raw.min(0.95)
                    }
                } else {
                    0.0
                };

                let stage_pct = self.map_stage_percent(self.stage, ratio);
                self.max_percent = self.max_percent.max(stage_pct.clamp(0.0, 100.0));

                match self.stage {
                    DownloadStage::Video => {
                        let candidate = if finished {
                            exact_total.or(Some(self.phase_downloaded)).filter(|&v| v > 0)
                        } else {
                            denom.or(Some(self.phase_downloaded)).filter(|&v| v > 0)
                        };
                        if let Some(v) = candidate {
                            self.known_video_total = Some(if finished {
                                v
                            } else {
                                self.known_video_total.unwrap_or(0).max(v)
                            });
                        }
                        if finished && self.expect_video {
                            self.video_finished = true;
                        }
                    }
                    DownloadStage::Audio => {
                        let candidate = if finished {
                            exact_total.or(Some(self.phase_downloaded)).filter(|&v| v > 0)
                        } else {
                            denom.or(Some(self.phase_downloaded)).filter(|&v| v > 0)
                        };
                        if let Some(v) = candidate {
                            self.known_audio_total = Some(if finished {
                                v
                            } else {
                                self.known_audio_total.unwrap_or(0).max(v)
                            });
                        }
                    }
                    DownloadStage::Muxing => {}
                }

                Some(self.build_update(prev_stage != self.stage))
            }
            ParsedLine::SfProg(SfProgKind::PostProcess { status }) => {
                let prev_stage = self.stage;
                self.stage = DownloadStage::Muxing;
                let ratio = match status.as_str() {
                    "finished" => 1.0,
                    "processing" => 0.5,
                    _ => 0.0,
                };
                let stage_pct = self.map_stage_percent(DownloadStage::Muxing, ratio);
                self.max_percent = self.max_percent.max(stage_pct.clamp(0.0, 100.0));
                Some(self.build_update(prev_stage != self.stage))
            }
            ParsedLine::Progress {
                percent,
                phase_total_bytes,
                ..
            } => {
                let prev_stage = self.stage;
                if *phase_total_bytes > 0 {
                    self.phase_total = self.phase_total.max(*phase_total_bytes);
                }
                let in_phase = if *percent >= 100.0 && self.phase_total > 0 {
                    self.phase_total
                } else {
                    ((*percent / 100.0) * self.phase_total as f64).round() as u64
                };
                self.phase_downloaded = self.phase_downloaded.max(in_phase);
                self.max_received = self
                    .max_received
                    .max(self.completed_bytes.saturating_add(self.phase_downloaded));
                let stage_pct = self.map_stage_percent(self.stage, (*percent / 100.0).clamp(0.0, 1.0));
                self.max_percent = self.max_percent.max(stage_pct.clamp(0.0, 100.0));
                Some(self.build_update(prev_stage != self.stage))
            }
            ParsedLine::PostProcessing => {
                let prev_stage = self.stage;
                self.stage = DownloadStage::Muxing;
                let stage_pct = self.map_stage_percent(DownloadStage::Muxing, 0.0);
                self.max_percent = self.max_percent.max(stage_pct);
                Some(self.build_update(prev_stage != self.stage))
            }
            ParsedLine::Other => None,
        }
    }
}

async fn pick_unique_destination(
    db: &sqlx::SqlitePool,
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
        if dest.exists() {
            continue;
        }
        let dest_str = dest.to_str().context("Unsupported output folder path")?;
        let exists_in_db: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM downloads WHERE destination_path=?)",
        )
        .bind(dest_str)
        .fetch_one(db)
        .await?;
        if !exists_in_db {
            return Ok((display_name, dest));
        }
    }
    bail!("Could not allocate an unused output filename.")
}

fn find_staged_output(staging_dir: &Path, expected_stem: &str, ext: &str) -> Result<PathBuf> {
    let exact = staging_dir.join(format!("{expected_stem}.{ext}"));
    if exact.is_file() {
        return Ok(exact);
    }
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in std::fs::read_dir(staging_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.ends_with(".part") || name.ends_with(".ytdl") || name.contains(".part-Frag") {
            continue;
        }
        let len = entry.metadata()?.len();
        if best.as_ref().is_none_or(|(b_len, _)| len > *b_len) {
            best = Some((len, path));
        }
    }
    best.map(|(_, p)| p)
        .ok_or_else(|| anyhow!("yt-dlp completed without creating the output file."))
}

async fn move_completed_file(src: &Path, dest: &Path) -> Result<()> {
    match tokio::fs::rename(src, dest).await {
        Ok(()) => Ok(()),
        Err(_) => {
            tokio::fs::copy(src, dest).await?;
            let _ = tokio::fs::remove_file(src).await;
            Ok(())
        }
    }
}

fn is_youtube_temp_artifact(file_name: &str, staging_stem: &str, dest_name: &str) -> bool {
    let is_temp_ext = file_name.ends_with(".part")
        || file_name.ends_with(".ytdl")
        || file_name.contains(".part-Frag");
    if !is_temp_ext {
        return false;
    }
    let stem_prefix = format!("{staging_stem}.");
    let dest_part = format!("{dest_name}.part");
    let dest_ytdl = format!("{dest_name}.ytdl");
    let dest_frag = format!("{dest_name}.part-Frag");
    file_name.starts_with(&stem_prefix)
        || file_name == dest_part
        || file_name == dest_ytdl
        || file_name.starts_with(&dest_frag)
}

async fn cleanup_youtube_temp_files(
    staging_dir: &Path,
    part_path: &Path,
    dest_path: &Path,
    staging_stem: &str,
) {
    for attempt in 0..4 {
        if staging_dir.exists() {
            if let Ok(mut entries) = tokio::fs::read_dir(staging_dir).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let path = entry.path();
                    if path.is_dir() {
                        let _ = tokio::fs::remove_dir_all(&path).await;
                    } else {
                        let _ = tokio::fs::remove_file(&path).await;
                    }
                }
            }
            if tokio::fs::remove_dir_all(staging_dir).await.is_ok() {
                break;
            }
        } else {
            break;
        }
        if attempt < 3 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    let _ = tokio::fs::remove_file(part_path).await;

    if let (Some(parent), Some(dest_name)) = (
        dest_path.parent(),
        dest_path.file_name().and_then(|s| s.to_str()),
    ) {
        if let Ok(mut entries) = tokio::fs::read_dir(parent).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if is_youtube_temp_artifact(name, staging_stem, dest_name) {
                    let _ = tokio::fs::remove_file(&path).await;
                }
            }
        }
    }
}

async fn update_youtube_db_sizes(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: i64,
    total: i64,
    downloaded: i64,
    now: i64,
) {
    let existing: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT d.total_bytes, (SELECT MAX(end_byte) FROM chunks WHERE download_id=d.id) FROM downloads d WHERE d.id=?",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .ok()
    .flatten();

    let Some((old_total, old_end)) = existing else {
        return;
    };
    let safe_total = total.max(1);
    let safe_next = downloaded.clamp(0, safe_total);
    if old_total.is_none() || old_end.is_some_and(|e| safe_total < e) {
        let _ = sqlx::query(
            "UPDATE chunks SET start_byte=0, end_byte=?, next_byte=? WHERE download_id=?",
        )
        .bind(safe_total)
        .bind(safe_next)
        .bind(id)
        .execute(&mut **tx)
        .await;
        let _ = sqlx::query("UPDATE downloads SET total_bytes=?, updated_ms=? WHERE id=?")
            .bind(safe_total)
            .bind(now)
            .bind(id)
            .execute(&mut **tx)
            .await;
    } else {
        let _ = sqlx::query("UPDATE downloads SET total_bytes=?, updated_ms=? WHERE id=?")
            .bind(safe_total)
            .bind(now)
            .bind(id)
            .execute(&mut **tx)
            .await;
        let _ = sqlx::query(
            "UPDATE chunks SET start_byte=0, end_byte=?, next_byte=? WHERE download_id=?",
        )
        .bind(safe_total)
        .bind(safe_next)
        .bind(id)
        .execute(&mut **tx)
        .await;
    }
}

async fn sync_youtube_db_progress(
    db: &sqlx::SqlitePool,
    id: i64,
    downloaded: i64,
    total: i64,
) {
    let mut tx = match db.begin().await {
        Ok(tx) => tx,
        Err(_) => return,
    };
    update_youtube_db_sizes(&mut tx, id, total, downloaded, now_ms()).await;
    let _ = tx.commit().await;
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

    let ytdlp = ensure_sidecar(&app, "yt-dlp").await.map_err(|err| err.to_string())?;
    let ffmpeg = ensure_sidecar(&app, "ffmpeg").await.map_err(|err| err.to_string())?;

    let stem_title = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("YouTube Download");
    let stem_clean = sanitize_filename(stem_title);
    let (display_name, dest) = pick_unique_destination(&e.db, &folder, &stem_clean, &format)
        .await
        .map_err(|err| format!("{err:#}"))?;

    let mut tx = e
        .db
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|err| err.to_string())?;
    let id: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id),0)+1 FROM downloads")
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
    let nonce: String = sqlx::query_scalar("SELECT lower(hex(randomblob(8)))")
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
    let part = folder.join(format!("{display_name}.{nonce}.part"));
    let total_est = request
        .estimated_bytes
        .filter(|&n| n > 0)
        .map(|n| n as i64);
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

    let staging_dir = folder.join(format!(".sf-yt-{nonce}"));
    if let Err(err) = tokio::fs::create_dir_all(&staging_dir).await {
        let _ = sqlx::query("UPDATE downloads SET status='failed', error=?, updated_ms=? WHERE id=?")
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

    let (mut cancel_rx, done_guard) = yt.register(id).await;
    let resolution = request.resolution.unwrap_or(1080);
    let engine = e.inner().clone();
    let app_handle = app.clone();
    let ytdlp_bin = ytdlp.clone();
    let ffmpeg_bin = ffmpeg.clone();
    let staging_stem = format!("sf_media_{id}");

    tokio::spawn(async move {
        let _done_guard = done_guard;
        let state = app_handle.state::<YoutubeState>();
        let template = staging_dir
            .join(format!("{staging_stem}.%(ext)s"))
            .to_string_lossy()
            .into_owned();

        let mut cmd = spawn_hidden_command(&ytdlp_bin);
        apply_js_runtime(&mut cmd);
        cmd.args(build_download_args(
            &url,
            &ffmpeg_bin,
            is_video,
            resolution,
            &format,
            &template,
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
                cleanup_youtube_temp_files(&staging_dir, &part, &dest, &staging_stem).await;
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
                state.unregister(id).await;
                let _ = app_handle.emit("dashboard-changed", id);
                return;
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stderr_buf = Arc::new(tokio::sync::Mutex::new(String::new()));
        let stderr_clone = stderr_buf.clone();
        let post_processing = Arc::new(AtomicBool::new(false));
        let post_flag = post_processing.clone();

        let stderr_task = tokio::spawn(async move {
            if let Some(err_io) = stderr {
                let mut lines = BufReader::new(err_io).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let t = line.trim();
                    if !t.is_empty() {
                        let mut buf = stderr_clone.lock().await;
                        if buf.len() + t.len() + 1 <= MAX_STDERR_BYTES {
                            if !buf.is_empty() {
                                buf.push('\n');
                            }
                            buf.push_str(t);
                        }
                    }
                }
            }
        });

        let mut normalizer = ProgressNormalizer::new(
            is_video,
            total_est.unwrap_or(0).max(0) as u64,
        );
        let mut last_elapsed_ms: u64 = 1;
        let mut last_db_sync = Instant::now();
        let mut stdout_lines = stdout.map(|s| BufReader::new(s).lines());
        let mut heartbeat = tokio::time::interval(Duration::from_millis(250));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let mut cancelled = false;
        let mut wait_status = None;

        loop {
            tokio::select! {
                res = cancel_rx.changed(), if !cancelled => {
                    if res.is_err() || *cancel_rx.borrow_and_update() {
                        cancelled = true;
                        terminate_and_reap_child(&mut child).await;
                        break;
                    }
                }
                line_res = async {
                    match stdout_lines.as_mut() {
                        Some(lines) => lines.next_line().await,
                        None => std::future::pending().await,
                    }
                } => {
                    match line_res {
                        Ok(Some(line)) => {
                            let parsed = parse_ytdlp_progress_line(&line);
                            if let Some(update) = normalizer.apply(&parsed) {
                                let is_mux = update.stage == DownloadStage::Muxing;
                                post_flag.store(is_mux, Ordering::Relaxed);
                                let ms = (started.elapsed().as_millis() as u64).max(last_elapsed_ms + 1);
                                last_elapsed_ms = ms;
                                (engine.telemetry_sink)(&Snapshot {
                                    id,
                                    protocol: if is_mux { "ffmpeg mux" } else { "yt-dlp / ffmpeg" },
                                    ips: 1,
                                    active: 1,
                                    stolen: 0,
                                    recycled: 0,
                                    depth: 1,
                                    received: update.received_bytes,
                                    elapsed_ms: ms,
                                });
                                if (update.stage_changed || last_db_sync.elapsed() >= Duration::from_millis(450))
                                    && update.db_total_bytes > 0
                                {
                                    last_db_sync = Instant::now();
                                    sync_youtube_db_progress(
                                        &engine.db,
                                        id,
                                        update.db_downloaded_bytes as i64,
                                        update.db_total_bytes as i64,
                                    )
                                    .await;
                                    let _ = app_handle.emit("dashboard-changed", id);
                                }
                            }
                        }
                        Ok(None) | Err(_) => {
                            let _ = &stdout_lines;
                            wait_status = child.wait().await.ok();
                            break;
                        }
                    }
                }
                _ = heartbeat.tick() => {
                    let is_mux = post_flag.load(Ordering::Relaxed);
                    let ms = (started.elapsed().as_millis() as u64).max(last_elapsed_ms + 1);
                    last_elapsed_ms = ms;
                    (engine.telemetry_sink)(&Snapshot {
                        id,
                        protocol: if is_mux { "ffmpeg mux" } else { "yt-dlp / ffmpeg" },
                        ips: 1,
                        active: 1,
                        stolen: 0,
                        recycled: 0,
                        depth: 1,
                        received: normalizer.max_received,
                        elapsed_ms: ms,
                    });
                }
            }
        }

        if cancelled {
            let _ = tokio::time::timeout(Duration::from_secs(2), stderr_task).await;
            cleanup_youtube_temp_files(&staging_dir, &part, &dest, &staging_stem).await;
            state.unregister(id).await;
            return;
        }

        let status = match wait_status {
            Some(s) => Ok(s),
            None => child.wait().await,
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), stderr_task).await;

        let outcome: Result<i64> = match status {
            Ok(exit) if exit.success() => {
                let staged = find_staged_output(&staging_dir, &staging_stem, &format);
                match staged {
                    Ok(src_path) => match move_completed_file(&src_path, &dest).await {
                        Ok(()) => match tokio::fs::metadata(&dest).await {
                            Ok(meta) => Ok(meta.len() as i64),
                            Err(err) => Err(anyhow!(err)),
                        },
                        Err(err) => Err(err),
                    },
                    Err(err) => Err(err),
                }
            }
            Ok(exit) => {
                let stderr_text = stderr_buf.lock().await.clone();
                if stderr_text.trim().is_empty() {
                    Err(anyhow!(
                        "yt-dlp exited with code {}",
                        exit.code().unwrap_or(-1)
                    ))
                } else {
                    Err(anyhow!(classify_ytdlp_error(&stderr_text).to_string()))
                }
            }
            Err(err) => Err(anyhow!("Failed running yt-dlp: {err}")),
        };

        cleanup_youtube_temp_files(&staging_dir, &part, &dest, &staging_stem).await;

        match outcome {
            Ok(actual_len) => {
                let final_received = (actual_len.max(0) as u64).max(normalizer.max_received);
                let ms = (started.elapsed().as_millis() as u64).max(last_elapsed_ms + 1);
                (engine.telemetry_sink)(&Snapshot {
                    id,
                    protocol: "yt-dlp / ffmpeg",
                    ips: 1,
                    active: 0,
                    stolen: 0,
                    recycled: 0,
                    depth: 0,
                    received: final_received,
                    elapsed_ms: ms,
                });
                let now = now_ms();
                if let Ok(mut tx) = engine.db.begin().await {
                    update_youtube_db_sizes(&mut tx, id, actual_len, actual_len, now).await;
                    let _ = sqlx::query(
                        "UPDATE downloads SET status='completed', error=NULL, updated_ms=? WHERE id=?",
                    )
                    .bind(now)
                    .bind(id)
                    .execute(&mut *tx)
                    .await;
                    let _ = tx.commit().await;
                }
                engine.completion_ready.notify_one();
            }
            Err(err) => {
                let _ = sqlx::query(
                    "UPDATE downloads SET status='failed', error=?, updated_ms=? WHERE id=?",
                )
                .bind(format!("{err:#}"))
                .bind(now_ms())
                .bind(id)
                .execute(&engine.db)
                .await;
            }
        }

        state.unregister(id).await;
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
        assert!(is_youtube_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(is_youtube_url("https://youtu.be/dQw4w9WgXcQ?si=abc"));
        assert!(is_youtube_url("https://www.youtube.com/shorts/abc123XYZ"));
        assert!(is_youtube_url("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RD"));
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
        );

        for args in [&probe_args, &download_args] {
            let joined = args.join(" ");
            assert!(
                args.windows(2)
                    .any(|w| w[0] == "--extractor-args"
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
                {"vcodec": "none", "acodec": "mp4a.40.2", "ext": "m4a", "filesize": 1600000, "abr": 128},
                {"vcodec": "none", "acodec": "opus", "ext": "webm", "filesize": 1400000, "abr": 112},
                {"vcodec": "avc1", "acodec": "none", "height": 720, "ext": "mp4", "filesize": 12000000},
                {"vcodec": "avc1", "acodec": "none", "height": 1080, "ext": "mp4", "filesize": 25000000},
                {"vcodec": "vp9", "acodec": "none", "height": 2160, "ext": "webm", "filesize": 90000000}
            ]
        }"#;
        let (probe, _) = parse_ytdlp_json(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            json,
            "C:\\Downloads\\SignalField".into(),
        )
        .unwrap();

        assert_eq!(probe.title, "Sample 4K Showcase");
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
    fn parses_ytdlp_stdout_progress_and_phases() {
        assert_eq!(
            parse_ytdlp_progress_line("[download] Destination: sf_media_1.f137.mp4"),
            ParsedLine::Destination
        );
        assert_eq!(
            parse_ytdlp_progress_line("[download]  42.3% of ~ 100.00MiB at    8.50MiB/s ETA 00:05"),
            ParsedLine::Progress {
                percent: 42.3,
                phase_total_bytes: 100 * 1024 * 1024,
                speed_bps: Some((8.5 * 1024.0 * 1024.0) as u64),
            }
        );
        assert_eq!(
            parse_ytdlp_progress_line("[download] 100% of   42.00MiB in 00:00:05 at 8.40MiB/s"),
            ParsedLine::Progress {
                percent: 100.0,
                phase_total_bytes: 42 * 1024 * 1024,
                speed_bps: Some((8.4 * 1024.0 * 1024.0) as u64),
            }
        );
        assert_eq!(
            parse_ytdlp_progress_line("[Merger] Merging formats into \"out.mp4\""),
            ParsedLine::PostProcessing
        );
    }

    #[test]
    fn sf_prog_parses_total_bytes_estimate_fallback_and_avoids_div_zero() {
        // Fresh normalizer where both total_bytes and total_bytes_estimate are missing/0.
        let mut unknown = ProgressNormalizer::new(true, 0);
        let u0 = unknown
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:downloading|600|0|NA|NA|avc1.640028|none",
            ))
            .unwrap();
        assert!(u0.normalized_percent.is_finite());
        assert!((u0.normalized_percent - 0.0).abs() < 1e-6);
        assert_eq!(u0.received_bytes, 600);

        // Missing total_bytes (NA), falls back to total_bytes_estimate (1000 bytes).
        let mut norm = ProgressNormalizer::new(true, 0);
        let u1 = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:downloading|500|NA|1000.0|250.5|avc1.640028|none",
            ))
            .unwrap();
        assert_eq!(u1.stage, DownloadStage::Video);
        assert!((u1.normalized_percent - 41.0).abs() < 1e-6);
        assert_eq!(u1.received_bytes, 500);

        // Subsequent tick missing both total fields retains prior phase_total cleanly without div-zero.
        let u2 = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:downloading|600|0|NA|NA|avc1.640028|none",
            ))
            .unwrap();
        assert!(u2.normalized_percent.is_finite());
        assert!((u2.normalized_percent - 49.2).abs() < 1e-6);
        assert_eq!(u2.received_bytes, 600);
    }

    #[test]
    fn normalizes_three_stage_progress_monotonically() {
        let mut norm = ProgressNormalizer::new(true, 100_000);

        // Stage 1: Video (0-82%)
        let v_mid = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:downloading|40000|80000|NA|5000|avc1|none",
            ))
            .unwrap();
        assert_eq!(v_mid.stage, DownloadStage::Video);
        assert!((v_mid.normalized_percent - 41.0).abs() < 1e-6);

        // Estimate jumps upward -> must remain monotonic (stay at 41.0%).
        let v_regress_guard = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:downloading|45000|NA|120000|5000|avc1|none",
            ))
            .unwrap();
        assert!((v_regress_guard.normalized_percent - 41.0).abs() < 1e-6);

        let v_done = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:finished|80000|80000|NA|NA|avc1|none",
            ))
            .unwrap();
        assert!((v_done.normalized_percent - 82.0).abs() < 1e-6);

        // Stage 2: Audio (82-95%)
        assert!(norm
            .apply(&parse_ytdlp_progress_line(
                "[download] Destination: sf_media_1.f140.m4a"
            ))
            .is_none());
        let a_mid = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:downloading|10000|20000|NA|2000|none|mp4a.40.2",
            ))
            .unwrap();
        assert_eq!(a_mid.stage, DownloadStage::Audio);
        assert!((a_mid.normalized_percent - 88.5).abs() < 1e-6);
        assert_eq!(a_mid.received_bytes, 90_000);

        let a_done = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:finished|20000|20000|NA|NA|none|mp4a.40.2",
            ))
            .unwrap();
        assert!((a_done.normalized_percent - 95.0).abs() < 1e-6);
        assert_eq!(a_done.received_bytes, 100_000);

        // Stage 3: Muxing (95-100%) via SF_POST
        let m_start = norm
            .apply(&parse_ytdlp_progress_line("SF_POST:started|avc1|mp4a.40.2"))
            .unwrap();
        assert_eq!(m_start.stage, DownloadStage::Muxing);
        assert!((m_start.normalized_percent - 95.0).abs() < 1e-6);

        let m_proc = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_POST:processing|avc1|mp4a.40.2",
            ))
            .unwrap();
        assert!((m_proc.normalized_percent - 97.5).abs() < 1e-6);

        let m_done = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_POST:finished|avc1|mp4a.40.2",
            ))
            .unwrap();
        assert!((m_done.normalized_percent - 100.0).abs() < 1e-6);
        assert_eq!(m_done.received_bytes, 100_000);
        assert_eq!(m_done.db_downloaded_bytes, 100_000);
        assert_eq!(m_done.db_total_bytes, 100_000);
    }

    #[test]
    fn youtube_normalizer_reports_real_bytes_and_never_stalls_at_82_percent() {
        // Inflated initial probe estimate (e.g. 6.91 GB) must NOT inflate db_total_bytes once real stream reports size.
        let mut norm = ProgressNormalizer::new(true, 6_910_000_000);

        // Starts at 0% with 0 real bytes.
        let start = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:downloading|0|NA|10000|0|avc1|mp4a.40.2",
            ))
            .unwrap();
        assert!((start.normalized_percent - 0.0).abs() < 1e-6);
        assert_eq!(start.db_downloaded_bytes, 0);

        // Early tiny fragment where downloaded_bytes >= total_bytes_estimate must NOT prematurely lock at 82.0%.
        let early_frag = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:downloading|12000|NA|10000|5000|avc1|mp4a.40.2",
            ))
            .unwrap();
        assert_eq!(early_frag.stage, DownloadStage::Video);
        assert!(early_frag.normalized_percent < 82.0, "early estimate pinned to {}", early_frag.normalized_percent);
        assert_eq!(early_frag.db_downloaded_bytes, 12_000);
        // Must NOT back-calculate 0.82 * 6.91 GB!
        assert!(early_frag.db_total_bytes < 1_000_000);

        // Real video stream completes at 80 MB.
        let v_done = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:finished|80000000|80000000|NA|NA|avc1|mp4a.40.2",
            ))
            .unwrap();
        assert!((v_done.normalized_percent - 82.0).abs() < 1e-6);
        assert_eq!(v_done.db_downloaded_bytes, 80_000_000);
        assert_eq!(v_done.db_total_bytes, 80_000_000);

        // Stream 2 (Audio) starts even when yt-dlp still reports combined info.vcodec="avc1" and no Destination line.
        let a_mid = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:downloading|5000000|10000000|NA|2000000|avc1|mp4a.40.2",
            ))
            .unwrap();
        assert_eq!(a_mid.stage, DownloadStage::Audio);
        assert!((a_mid.normalized_percent - 88.5).abs() < 1e-6);
        assert_eq!(a_mid.db_downloaded_bytes, 85_000_000);
        assert_eq!(a_mid.db_total_bytes, 90_000_000);

        let a_done = norm
            .apply(&parse_ytdlp_progress_line(
                "SF_PROG:finished|10000000|10000000|NA|NA|avc1|mp4a.40.2",
            ))
            .unwrap();
        assert!((a_done.normalized_percent - 95.0).abs() < 1e-6);
        assert_eq!(a_done.db_downloaded_bytes, 90_000_000);
        assert_eq!(a_done.db_total_bytes, 90_000_000);

        // Stage 3: Muxing finishes at 100%.
        let m_done = norm
            .apply(&parse_ytdlp_progress_line("SF_POST:finished|avc1|mp4a.40.2"))
            .unwrap();
        assert_eq!(m_done.stage, DownloadStage::Muxing);
        assert!((m_done.normalized_percent - 100.0).abs() < 1e-6);
        assert_eq!(m_done.db_downloaded_bytes, 90_000_000);
    }

    #[tokio::test]
    async fn cleanup_removes_staging_dir_and_leftover_part_ytdl_files() {
        let root = std::env::temp_dir().join(format!("sf_cleanup_test_{}", now_ms()));
        let staging_dir = root.join(".sf-yt-deadbeef");
        tokio::fs::create_dir_all(&staging_dir).await.unwrap();

        let dest = root.join("Sample Video.mp4");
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

        cleanup_youtube_temp_files(&staging_dir, &part, &dest, "sf_media_1").await;

        assert!(!staging_dir.exists());
        assert!(!part.exists());
        assert!(!folder_part.exists());
        assert!(!folder_ytdl.exists());
        assert!(!folder_frag.exists());
        assert!(other_job_part.exists());
        assert!(unrelated.exists());

        let _ = tokio::fs::remove_dir_all(&root).await;
    }

    #[tokio::test]
    async fn canceling_youtube_job_terminates_process_tree_and_cleans_temp_files() {
        #[cfg(windows)]
        assert_eq!(
            build_taskkill_args(4242),
            ["/F", "/T", "/PID", "4242"]
        );

        let root = std::env::temp_dir().join(format!("sf_cancel_job_test_{}", now_ms()));
        let staging_dir = root.join(".sf-yt-cafebabe");
        tokio::fs::create_dir_all(&staging_dir).await.unwrap();
        let dest = root.join("Cancel Video.mp4");
        let part = root.join("Cancel Video.mp4.cafebabe.part");
        let temp_part = staging_dir.join("sf_media_99.f137.mp4.part");
        let temp_ytdl = staging_dir.join("sf_media_99.f137.mp4.ytdl");
        tokio::fs::write(&part, b"part").await.unwrap();
        tokio::fs::write(&temp_part, b"part").await.unwrap();
        tokio::fs::write(&temp_ytdl, b"ytdl").await.unwrap();

        let state = Arc::new(YoutubeState::default());
        let (mut cancel_rx, done_guard) = state.register(99).await;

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
        let part_clone = part.clone();
        let dest_clone = dest.clone();
        let worker = tokio::spawn(async move {
            let _done_guard = done_guard;
            let _ = cancel_rx.changed().await;
            terminate_and_reap_child(&mut child).await;
            assert!(child.try_wait().unwrap().is_some());
            cleanup_youtube_temp_files(&staging_clone, &part_clone, &dest_clone, "sf_media_99")
                .await;
        });

        assert!(state.cancel(99).await);
        worker.await.unwrap();
        assert!(!staging_dir.exists());
        assert!(!part.exists());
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
        sync_youtube_db_progress(&pool, 1, 41_000, 100_000).await;
        sync_youtube_db_progress(&pool, 1, 120_000, 150_000).await;
        sync_youtube_db_progress(&pool, 1, 90_000, 90_000).await;

        let (total, next_byte, end_byte): (i64, i64, i64) = sqlx::query_as(
            "SELECT d.total_bytes, c.next_byte, c.end_byte FROM downloads d JOIN chunks c ON c.download_id=d.id WHERE d.id=1",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((total, next_byte, end_byte), (90_000, 90_000, 90_000));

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
