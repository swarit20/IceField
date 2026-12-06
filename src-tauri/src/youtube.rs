use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::{watch, Mutex},
};

use crate::engine::{telemetry::Snapshot, Engine};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(45);
const THUMB_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_THUMB_BYTES: usize = 2 * 1024 * 1024;
const RESOLUTION_BUCKETS: &[(u32, &str)] = &[
    (2160, "4K (2160p)"),
    (1440, "1440p"),
    (1080, "1080p"),
    (720, "720p"),
    (480, "480p"),
];

#[derive(Default)]
pub struct YoutubeState {
    jobs: Mutex<HashMap<i64, watch::Sender<bool>>>,
}

impl YoutubeState {
    pub async fn register(&self, id: i64) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        self.jobs.lock().await.insert(id, tx);
        rx
    }

    pub async fn cancel(&self, id: i64) -> bool {
        if let Some(tx) = self.jobs.lock().await.remove(&id) {
            let _ = tx.send(true);
            true
        } else {
            false
        }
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
enum ParsedLine {
    Destination,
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

fn sidecar_candidates(app: &AppHandle, base_name: &str) -> Vec<PathBuf> {
    let suffix = exe_suffix();
    let triple = target_triple();
    let plain = format!("{base_name}{suffix}");
    let tripled = format!("{base_name}-{triple}{suffix}");
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join(&plain));
            out.push(dir.join(&tripled));
        }
    }
    if let Ok(res) = app.path().resource_dir() {
        out.push(res.join(&plain));
        out.push(res.join("bin").join(&plain));
        out.push(res.join(&tripled));
        out.push(res.join("bin").join(&tripled));
    }
    let manifest_bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("bin");
    out.push(manifest_bin.join(&tripled));
    out.push(manifest_bin.join(&plain));
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            out.push(dir.join(&plain));
        }
    }
    out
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

pub fn resolve_sidecar(app: &AppHandle, base_name: &str) -> Result<PathBuf> {
    for candidate in sidecar_candidates(app, base_name) {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!(
        "Missing {} sidecar binary. Expected it bundled alongside SignalField or in src-tauri/bin/.",
        base_name
    )
}

fn spawn_hidden_command(binary: &Path) -> Command {
    let mut cmd = Command::new(binary);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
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
        let chosen = at_top_height
            .iter()
            .filter(|f| f.ext.as_deref() == Some(prefer_ext) && !has_audio(f))
            .max_by(|a, b| {
                a.tbr
                    .or(a.vbr)
                    .unwrap_or(0.0)
                    .total_cmp(&b.tbr.or(b.vbr).unwrap_or(0.0))
            })
            .copied()
            .or_else(|| {
                at_top_height
                    .iter()
                    .filter(|f| !has_audio(f))
                    .max_by(|a, b| {
                        a.tbr
                            .or(a.vbr)
                            .unwrap_or(0.0)
                            .total_cmp(&b.tbr.or(b.vbr).unwrap_or(0.0))
                    })
                    .copied()
            })
            .or_else(|| {
                at_top_height
                    .into_iter()
                    .max_by(|a, b| {
                        a.tbr
                            .or(a.vbr)
                            .unwrap_or(0.0)
                            .total_cmp(&b.tbr.or(b.vbr).unwrap_or(0.0))
                    })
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

#[tauri::command]
pub async fn probe_youtube_media(app: AppHandle, url: String) -> Result<YouTubeProbe, String> {
    let normalized = normalize_youtube_url(&url).map_err(|e| format!("{e:#}"))?;
    let ytdlp = resolve_sidecar(&app, "yt-dlp").map_err(|e| format!("{e:#}"))?;
    let default_dir = app
        .path()
        .download_dir()
        .map_err(|e| e.to_string())?
        .join("SignalField")
        .to_string_lossy()
        .into_owned();

    let mut cmd = spawn_hidden_command(&ytdlp);
    apply_js_runtime(&mut cmd);
    cmd.args([
        "-J",
        "--no-playlist",
        "--no-warnings",
        "--skip-download",
        &normalized,
    ]);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start yt-dlp: {e}"))?;
    let output = tokio::time::timeout(PROBE_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "Timed out while fetching YouTube video details.".to_string())?
        .map_err(|e| format!("Could not read yt-dlp output: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let hint = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("yt-dlp failed to inspect this video.");
        return Err(hint.trim().to_string());
    }

    let (mut probe, thumb_url) =
        parse_ytdlp_json(&normalized, &output.stdout, default_dir).map_err(|e| format!("{e:#}"))?;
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

fn parse_ytdlp_progress_line(line: &str) -> ParsedLine {
    let trimmed = line.trim();
    if trimmed.starts_with("[Merger]") || trimmed.starts_with("[ExtractAudio]") {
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
        if name.ends_with(".part") || name.ends_with(".ytdl") {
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

async fn sync_youtube_db_progress(
    db: &sqlx::SqlitePool,
    id: i64,
    received: i64,
    total: Option<i64>,
) {
    let mut tx = match db.begin().await {
        Ok(tx) => tx,
        Err(_) => return,
    };
    let effective_total = total.map(|t| t.max(received).max(1));
    let next_byte = received.max(0);
    let end_byte = effective_total.unwrap_or(i64::MAX).max(next_byte);
    if let Some(t) = effective_total {
        let _ = sqlx::query("UPDATE downloads SET total_bytes=?, updated_ms=? WHERE id=?")
            .bind(t)
            .bind(now_ms())
            .bind(id)
            .execute(&mut *tx)
            .await;
    } else {
        let _ = sqlx::query("UPDATE downloads SET updated_ms=? WHERE id=?")
            .bind(now_ms())
            .bind(id)
            .execute(&mut *tx)
            .await;
    }
    let _ = sqlx::query("UPDATE chunks SET end_byte=?, next_byte=? WHERE download_id=?")
        .bind(end_byte)
        .bind(next_byte)
        .bind(id)
        .execute(&mut *tx)
        .await;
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
        app.path()
            .download_dir()
            .map_err(|err| err.to_string())?
            .join("SignalField")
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

    let ytdlp = resolve_sidecar(&app, "yt-dlp").map_err(|err| format!("{err:#}"))?;
    let ffmpeg = resolve_sidecar(&app, "ffmpeg").map_err(|err| format!("{err:#}"))?;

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

    let _ = app.emit("dashboard-changed", id);

    let mut cancel_rx = yt.register(id).await;
    let resolution = request.resolution.unwrap_or(1080);
    let engine = e.inner().clone();
    let app_handle = app.clone();
    let ytdlp_bin = ytdlp.clone();
    let ffmpeg_bin = ffmpeg.clone();
    let staging_stem = format!("sf_media_{id}");

    tokio::spawn(async move {
        let state = app_handle.state::<YoutubeState>();
        let template = staging_dir
            .join(format!("{staging_stem}.%(ext)s"))
            .to_string_lossy()
            .into_owned();

        let mut cmd = spawn_hidden_command(&ytdlp_bin);
        apply_js_runtime(&mut cmd);
        cmd.args([
            "--newline",
            "--progress",
            "--no-playlist",
            "--no-part",
            "--ffmpeg-location",
        ])
        .arg(&ffmpeg_bin);

        if is_video {
            let selector =
                format!("bestvideo[height<={resolution}]+bestaudio/best[height<={resolution}]/best");
            cmd.args(["-f", &selector, "--merge-output-format", &format]);
        } else {
            cmd.args(["-x", "--audio-format", &format, "--audio-quality", "0"]);
        }
        cmd.args(["-o", &template, &url]);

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
                let _ = tokio::fs::remove_dir_all(&staging_dir).await;
                let _ = sqlx::query(
                    "UPDATE downloads SET status='failed', error=?, updated_ms=? WHERE id=?",
                )
                .bind(format!("Could not start yt-dlp: {err}"))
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
        let last_error = Arc::new(tokio::sync::Mutex::new(None::<String>));
        let last_err_clone = last_error.clone();
        let post_processing = Arc::new(AtomicBool::new(false));
        let post_flag = post_processing.clone();

        let stderr_task = tokio::spawn(async move {
            if let Some(err_io) = stderr {
                let mut lines = BufReader::new(err_io).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let t = line.trim();
                    if !t.is_empty() && !t.starts_with("WARNING:") {
                        *last_err_clone.lock().await = Some(t.to_string());
                    }
                }
            }
        });

        let mut completed_phases: u64 = 0;
        let mut current_phase_total: u64 = 0;
        let mut current_phase_received: u64 = 0;
        let mut max_received: u64 = 0;
        let mut max_total: u64 = total_est.unwrap_or(0) as u64;
        let mut last_elapsed_ms: u64 = 1;
        let mut last_db_sync = Instant::now();
        let mut stdout_lines = stdout.map(|s| BufReader::new(s).lines());
        let mut heartbeat = tokio::time::interval(Duration::from_millis(250));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let mut cancelled = false;
        let mut wait_status = None;

        loop {
            tokio::select! {
                _ = cancel_rx.changed(), if !cancelled => {
                    if *cancel_rx.borrow() {
                        cancelled = true;
                        let _ = child.kill().await;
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
                            match parse_ytdlp_progress_line(&line) {
                                ParsedLine::Destination => {
                                    if current_phase_received > 0 || current_phase_total > 0 {
                                        completed_phases = completed_phases.saturating_add(current_phase_total.max(current_phase_received));
                                        current_phase_received = 0;
                                        current_phase_total = 0;
                                    }
                                }
                                ParsedLine::Progress { percent, phase_total_bytes, .. } => {
                                    if phase_total_bytes > 0 {
                                        current_phase_total = current_phase_total.max(phase_total_bytes);
                                    }
                                    let in_phase = if percent >= 100.0 && current_phase_total > 0 {
                                        current_phase_total
                                    } else {
                                        ((percent / 100.0) * current_phase_total as f64).round() as u64
                                    };
                                    current_phase_received = current_phase_received.max(in_phase);
                                    let cumulative = completed_phases.saturating_add(current_phase_received);
                                    if cumulative >= max_received {
                                        max_received = cumulative;
                                    }
                                    max_total = max_total
                                        .max(completed_phases.saturating_add(current_phase_total))
                                        .max(max_received);

                                    let ms = (started.elapsed().as_millis() as u64).max(last_elapsed_ms + 1);
                                    last_elapsed_ms = ms;
                                    (engine.telemetry_sink)(&Snapshot {
                                        id,
                                        protocol: "yt-dlp / ffmpeg",
                                        ips: 1,
                                        active: 1,
                                        stolen: 0,
                                        recycled: 0,
                                        depth: 1,
                                        received: max_received,
                                        elapsed_ms: ms,
                                    });
                                    if last_db_sync.elapsed() >= Duration::from_millis(450) {
                                        last_db_sync = Instant::now();
                                        let total_arg = if max_total > 0 { Some(max_total as i64) } else { None };
                                        sync_youtube_db_progress(&engine.db, id, max_received as i64, total_arg).await;
                                        let _ = app_handle.emit("dashboard-changed", id);
                                    }
                                }
                                ParsedLine::PostProcessing => {
                                    post_flag.store(true, Ordering::Relaxed);
                                }
                                ParsedLine::Other => {}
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
                    if !post_flag.load(Ordering::Relaxed) {
                        let ms = (started.elapsed().as_millis() as u64).max(last_elapsed_ms + 1);
                        last_elapsed_ms = ms;
                        (engine.telemetry_sink)(&Snapshot {
                            id,
                            protocol: "yt-dlp / ffmpeg",
                            ips: 1,
                            active: 1,
                            stolen: 0,
                            recycled: 0,
                            depth: 1,
                            received: max_received,
                            elapsed_ms: ms,
                        });
                    }
                }
            }
        }

        if cancelled {
            let _ = child.wait().await;
            let _ = stderr_task.await;
            let _ = tokio::fs::remove_dir_all(&staging_dir).await;
            let _ = tokio::fs::remove_file(&part).await;
            state.unregister(id).await;
            return;
        }

        let status = match wait_status {
            Some(s) => Ok(s),
            None => child.wait().await,
        };
        let _ = stderr_task.await;

        let outcome: Result<i64> = match status {
            Ok(exit) if exit.success() => {
                let staged = find_staged_output(&staging_dir, &staging_stem, &format);
                match staged {
                    Ok(src_path) => {
                        match move_completed_file(&src_path, &dest).await {
                            Ok(()) => match tokio::fs::metadata(&dest).await {
                                Ok(meta) => Ok(meta.len() as i64),
                                Err(err) => Err(anyhow!(err)),
                            },
                            Err(err) => Err(err),
                        }
                    }
                    Err(err) => Err(err),
                }
            }
            Ok(exit) => {
                let msg = last_error
                    .lock()
                    .await
                    .clone()
                    .unwrap_or_else(|| format!("yt-dlp exited with code {}", exit.code().unwrap_or(-1)));
                Err(anyhow!(msg))
            }
            Err(err) => Err(anyhow!("Failed running yt-dlp: {err}")),
        }
        .map_err(|err| err);

        let _ = tokio::fs::remove_dir_all(&staging_dir).await;
        let _ = tokio::fs::remove_file(&part).await;

        match outcome {
            Ok(actual_len) => {
                let final_received = (actual_len.max(0) as u64).max(max_received);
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
                    let _ = sqlx::query("UPDATE downloads SET total_bytes=?, updated_ms=? WHERE id=?")
                        .bind(actual_len)
                        .bind(now)
                        .bind(id)
                        .execute(&mut *tx)
                        .await;
                    let _ = sqlx::query(
                        "UPDATE chunks SET start_byte=0, end_byte=?, next_byte=? WHERE download_id=?",
                    )
                    .bind(actual_len)
                    .bind(actual_len)
                    .bind(id)
                    .execute(&mut *tx)
                    .await;
                    let _ = sqlx::query(
                        "UPDATE downloads SET status='completed', error=NULL, total_bytes=?, updated_ms=? WHERE id=?",
                    )
                    .bind(actual_len)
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
    fn sanitizes_filenames_safely() {
        assert_eq!(
            sanitize_filename("My: Video / Part <1> | Best? *.. "),
            "My_ Video _ Part _1_ _ Best_ _"
        );
    }
}
