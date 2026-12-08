use crate::engine::{
    http::{parse_url, range_bounds, same_site_redirect, served_range, ByteRange},
    telemetry::Snapshot,
    transport::Transport,
    Engine,
};
use anyhow::{bail, ensure, Context, Result};
use futures_util::TryStreamExt;
use reqwest::{
    header::{
        HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, CONTENT_TYPE, ETAG, IF_RANGE,
        LAST_MODIFIED, LOCATION, RANGE,
    },
    Method, Response, Url,
};
use std::{
    collections::{HashMap, VecDeque},
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    process::Command,
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout, Instant},
};

pub const VIDEO_WORKERS_CEILING: usize = 8;
pub const AUDIO_WORKERS_CEILING: usize = 4;
const SMALL_STREAM_THRESHOLD: u64 = 512 * 1024;
const MIN_CHUNK_BYTES: u64 = 256 * 1024;
const MAX_CHUNK_BYTES: u64 = 2 * 1024 * 1024;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone)]
pub struct StreamSpec {
    pub format_id: String,
    pub url: String,
    pub protocol: Option<String>,
    pub ext: Option<String>,
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
    pub headers: Vec<(String, String)>,
    pub filesize: Option<u64>,
    pub filesize_approx: Option<u64>,
}

// Keep direct stream URLs and signed headers out of logs.
impl std::fmt::Debug for StreamSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamSpec")
            .field("format_id", &self.format_id)
            .field("protocol", &self.protocol)
            .field("ext", &self.ext)
            .field("headers_count", &self.headers.len())
            .finish()
    }
}

#[derive(Clone, Debug)]
pub enum AccelPlan {
    VideoDual {
        video: StreamSpec,
        audio: StreamSpec,
        format: String,
    },
    VideoSingle {
        video: StreamSpec,
        format: String,
    },
    AudioOnly {
        audio: StreamSpec,
        format: String,
    },
}

impl AccelPlan {
    pub fn combined_known_bytes(&self) -> u64 {
        let sz = |s: &StreamSpec| s.filesize.or(s.filesize_approx).unwrap_or(0);
        match self {
            Self::VideoDual { video, audio, .. } => sz(video).saturating_add(sz(audio)),
            Self::VideoSingle { video, .. } => sz(video),
            Self::AudioOnly { audio, .. } => sz(audio),
        }
    }
}

#[derive(Debug)]
pub struct FallbackSignal {
    #[allow(dead_code)]
    pub reason: String,
    pub retry_ipv4: bool,
}

#[derive(Debug)]
pub enum ParallelOutcome {
    Completed {
        staged_path: PathBuf,
        received_bytes: u64,
    },
    Cancelled,
    Fallback(FallbackSignal),
}

#[derive(Clone, Copy, Debug)]
pub struct StallPolicy {
    pub startup_grace: Duration,
    pub low_rate_bps: u64,
    pub stall_timeout: Duration,
}

impl Default for StallPolicy {
    fn default() -> Self {
        Self {
            startup_grace: Duration::from_secs(5),
            low_rate_bps: 300 * 1024,
            stall_timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Default)]
pub struct AccelCounters {
    pub video_bytes: AtomicU64,
    pub audio_bytes: AtomicU64,
    pub video_total: AtomicU64,
    pub audio_total: AtomicU64,
    // 0 = downloading, 1 = muxing, 2 = muxing finished
    pub stage: AtomicU8,
}

impl AccelCounters {
    pub fn received(&self) -> u64 {
        self.video_bytes
            .load(Ordering::Relaxed)
            .saturating_add(self.audio_bytes.load(Ordering::Relaxed))
    }

    pub fn total(&self, initial_combined: u64, is_dual: bool) -> u64 {
        let rec = self.received();
        let v = self.video_total.load(Ordering::Relaxed);
        let a = self.audio_total.load(Ordering::Relaxed);
        if is_dual {
            if v > 0 && a > 0 {
                v.saturating_add(a).max(rec)
            } else {
                initial_combined.max(v.saturating_add(a)).max(rec)
            }
        } else {
            let single = v.max(a);
            if single > 0 {
                single.max(rec)
            } else {
                initial_combined.max(rec)
            }
        }
    }

    pub fn percent(&self, initial_combined: u64, is_dual: bool) -> f64 {
        let st = self.stage.load(Ordering::Relaxed);
        if st >= 2 {
            return 99.0;
        }
        if st == 1 {
            return 95.0;
        }
        let total = self.total(initial_combined, is_dual);
        if total == 0 {
            0.0
        } else {
            (95.0 * self.received() as f64 / total as f64).clamp(0.0, 95.0)
        }
    }
}

pub fn is_progressive_http(url: &str, protocol: Option<&str>) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.has_host()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    let Some(proto) = protocol else {
        return false;
    };
    let p = proto.trim().to_ascii_lowercase();
    if !matches!(p.as_str(), "http" | "https") {
        return false;
    }
    let path_lower = parsed.path().to_ascii_lowercase();
    !path_lower.ends_with(".m3u8") && !path_lower.ends_with(".mpd")
}

fn mp4_video_copy_ok(spec: &StreamSpec) -> bool {
    let ext_ok = spec
        .ext
        .as_deref()
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "mp4" | "m4v" | "mov"));
    if !ext_ok {
        return false;
    }
    match spec.vcodec.as_deref() {
        None | Some("none") => true,
        Some(v) => {
            let l = v.to_ascii_lowercase();
            l.starts_with("avc")
                || l.starts_with("h264")
                || l.starts_with("hev")
                || l.starts_with("hvc")
                || l.starts_with("av01")
                || l.starts_with("mp4v")
        }
    }
}

fn mp4_audio_copy_ok(spec: &StreamSpec) -> bool {
    let ext_ok = spec
        .ext
        .as_deref()
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "m4a" | "mp4" | "aac"));
    if !ext_ok {
        return false;
    }
    match spec.acodec.as_deref() {
        None | Some("none") => true,
        Some(a) => {
            let l = a.to_ascii_lowercase();
            l.starts_with("mp4a") || l.starts_with("aac") || l.starts_with("opus")
        }
    }
}

fn webm_copy_ok(spec: &StreamSpec) -> bool {
    spec.ext
        .as_deref()
        .is_some_and(|e| e.eq_ignore_ascii_case("webm"))
}

pub fn choose_parallel_plan(
    is_video: bool,
    target_format: &str,
    selector: Option<&str>,
    specs: &HashMap<String, StreamSpec>,
) -> Option<AccelPlan> {
    let fmt = target_format.trim().to_ascii_lowercase();
    let sel = selector?.trim();
    if sel.is_empty() {
        return None;
    }

    if is_video {
        if let Some((v_id, a_id)) = sel.split_once('+') {
            let v = specs.get(v_id)?;
            let a = specs.get(a_id)?;
            if !is_progressive_http(&v.url, v.protocol.as_deref())
                || !is_progressive_http(&a.url, a.protocol.as_deref())
            {
                return None;
            }
            let copy_ok = match fmt.as_str() {
                "mp4" => mp4_video_copy_ok(v) && mp4_audio_copy_ok(a),
                "webm" => webm_copy_ok(v) && webm_copy_ok(a),
                _ => false,
            };
            copy_ok.then(|| AccelPlan::VideoDual {
                video: v.clone(),
                audio: a.clone(),
                format: fmt,
            })
        } else {
            let v = specs.get(sel)?;
            if !is_progressive_http(&v.url, v.protocol.as_deref()) {
                return None;
            }
            let copy_ok = match fmt.as_str() {
                "mp4" => mp4_video_copy_ok(v),
                "webm" => webm_copy_ok(v),
                _ => false,
            };
            copy_ok.then(|| AccelPlan::VideoSingle {
                video: v.clone(),
                format: fmt,
            })
        }
    } else {
        if sel.contains('+') {
            return None;
        }
        let a = specs.get(sel)?;
        if !is_progressive_http(&a.url, a.protocol.as_deref()) {
            return None;
        }
        if !matches!(fmt.as_str(), "mp3" | "m4a" | "opus" | "wav") {
            return None;
        }
        Some(AccelPlan::AudioOnly {
            audio: a.clone(),
            format: fmt,
        })
    }
}

pub fn merge_http_headers(
    page_headers: Option<&HashMap<String, String>>,
    format_headers: Option<&HashMap<String, String>>,
) -> Vec<(String, String)> {
    let mut merged: HashMap<String, String> = HashMap::new();
    for map in [page_headers, format_headers].into_iter().flatten() {
        for (k, v) in map {
            let name = k.trim();
            if name.is_empty()
                || matches!(
                    name.to_ascii_lowercase().as_str(),
                    "host"
                        | "content-length"
                        | "range"
                        | "if-range"
                        | "connection"
                        | "accept-encoding"
                )
            {
                continue;
            }
            if HeaderName::from_bytes(name.as_bytes()).is_ok() && HeaderValue::from_str(v).is_ok() {
                merged.insert(name.to_string(), v.to_string());
            }
        }
    }
    let mut pairs: Vec<(String, String)> = merged.into_iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    pairs
}

fn is_sensitive_header(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "cookie" | "authorization" | "proxy-authorization" | "referer" | "origin"
    ) || l.starts_with("x-")
}

pub(crate) async fn send_stream_request(
    client: &Transport,
    method: Method,
    original: &Url,
    headers: &[(String, String)],
    range: Option<ByteRange>,
    validator: Option<&str>,
) -> Result<Response> {
    let mut url = original.clone();
    let mut forward_sensitive = true;
    for _ in 0..10 {
        let mut req = client
            .builder(method.clone(), url.clone())
            .header(ACCEPT_ENCODING, "identity");
        for (k, v) in headers {
            if !forward_sensitive && is_sensitive_header(k) {
                continue;
            }
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                req = req.header(hn, hv);
            }
        }
        if let Some(range) = range {
            let value = match range {
                ByteRange::Span(start, end) => format!("bytes={}-{}", start, end - 1),
                ByteRange::From(start) => format!("bytes={start}-"),
            };
            req = req.header(RANGE, value);
            if let Some(v) = validator {
                req = req.header(IF_RANGE, v);
            }
        }
        let resp = client.send(req.build()?).await?;
        if !resp.status().is_redirection() {
            return Ok(resp);
        }
        let loc = resp
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .context("Redirect without Location header")?;
        let next = url.join(loc)?;
        ensure!(
            matches!(next.scheme(), "http" | "https")
                && next.username().is_empty()
                && next.password().is_none(),
            "Unsupported redirect URL"
        );
        ensure!(
            !(url.scheme() == "https" && next.scheme() == "http"),
            "Insecure HTTPS to HTTP redirect"
        );
        forward_sensitive &= same_site_redirect(original, &next);
        url = next;
    }
    bail!("Too many redirects")
}

fn validator_from_headers(h: &HeaderMap) -> Option<String> {
    h.get(ETAG)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.starts_with("W/"))
        .or_else(|| h.get(LAST_MODIFIED).and_then(|v| v.to_str().ok()))
        .map(str::to_owned)
}

fn retry_after_delay(headers: &HeaderMap, default_ms: u64) -> Duration {
    if let Some(raw) = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        if let Ok(secs) = raw.parse::<u64>() {
            return Duration::from_secs(secs.clamp(1, 10));
        }
    }
    Duration::from_millis(default_ms)
}

fn is_html_content(resp: &Response) -> bool {
    resp.headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            let mime = ct.split(';').next().unwrap_or("").trim();
            mime.eq_ignore_ascii_case("text/html")
                || mime.eq_ignore_ascii_case("application/xhtml+xml")
        })
}

async fn sleep_cancelable(dur: Duration, stop: &AtomicBool, cancel_rx: &mut watch::Receiver<bool>) -> bool {
    if stop.load(Ordering::Relaxed) || *cancel_rx.borrow() {
        return false;
    }
    tokio::select! {
        _ = sleep(dur) => !stop.load(Ordering::Relaxed) && !*cancel_rx.borrow(),
        _ = cancel_rx.changed() => false,
    }
}

#[derive(Clone, Debug)]
struct RangeCheck {
    total: u64,
    validator: Option<String>,
}

async fn verify_stream_ranges(
    client: &Transport,
    url: &Url,
    headers: &[(String, String)],
    stop: &AtomicBool,
    cancel_rx: &mut watch::Receiver<bool>,
) -> std::result::Result<RangeCheck, String> {
    let mut attempt = 0u32;
    let first_resp = loop {
        let send = send_stream_request(
            client,
            Method::GET,
            url,
            headers,
            Some(ByteRange::Span(0, 1)),
            None,
        );
        let resp = tokio::select! {
            _ = cancel_rx.changed() => return Err("cancelled".into()),
            res = send => res.map_err(|e| format!("Range probe request failed: {e}"))?,
        };
        let code = resp.status().as_u16();
        if matches!(code, 429 | 503) && attempt < 2 {
            let delay = retry_after_delay(resp.headers(), 400u64 << attempt);
            attempt += 1;
            if !sleep_cancelable(delay, stop, cancel_rx).await {
                return Err("cancelled".into());
            }
            continue;
        }
        break resp;
    };

    if first_resp.status().as_u16() != 206 {
        return Err(format!(
            "Stream returned HTTP {} instead of 206 Partial Content",
            first_resp.status().as_u16()
        ));
    }
    if is_html_content(&first_resp) {
        return Err("Stream returned HTML instead of media".into());
    }
    let (start0, end0, total0) =
        served_range(&first_resp).map_err(|e| format!("Invalid Content-Range on probe 0: {e}"))?;
    if start0 != 0 || end0 < 1 || total0 <= 1 {
        return Err("Invalid initial byte range bounds".into());
    }
    let total = u64::try_from(total0).map_err(|_| "Invalid stream length".to_string())?;
    let validator0 = validator_from_headers(first_resp.headers());
    let mut first_resp = first_resp;
    let _ = timeout(Duration::from_millis(400), first_resp.chunk()).await;

    // Require a valid nonzero offset 206 + matching Content-Range + validator before splitting.
    let mid = (total0 / 2).max(1);
    let mut attempt2 = 0u32;
    let second_resp = loop {
        let send = send_stream_request(
            client,
            Method::GET,
            url,
            headers,
            Some(ByteRange::Span(mid, mid + 1)),
            validator0.as_deref(),
        );
        let resp = tokio::select! {
            _ = cancel_rx.changed() => return Err("cancelled".into()),
            res = send => res.map_err(|e| format!("Midpoint range check failed: {e}"))?,
        };
        let code = resp.status().as_u16();
        if matches!(code, 429 | 503) && attempt2 < 2 {
            let delay = retry_after_delay(resp.headers(), 400u64 << attempt2);
            attempt2 += 1;
            if !sleep_cancelable(delay, stop, cancel_rx).await {
                return Err("cancelled".into());
            }
            continue;
        }
        break resp;
    };

    if second_resp.status().as_u16() != 206 {
        return Err(format!(
            "Midpoint range check returned HTTP {} instead of 206",
            second_resp.status().as_u16()
        ));
    }
    let (start1, end1, total1) =
        served_range(&second_resp).map_err(|e| format!("Invalid Content-Range on midpoint check: {e}"))?;
    if start1 != mid || end1 <= mid || total1 != total0 {
        return Err("Midpoint Content-Range disagreed with initial probe".into());
    }
    let validator1 = validator_from_headers(second_resp.headers());
    if validator0.is_some() && validator1.is_some() && validator0 != validator1 {
        return Err("Stream validator changed during range probe".into());
    }
    let _ = range_bounds(&second_resp);
    Ok(RangeCheck {
        total,
        validator: validator1.or(validator0),
    })
}

fn write_all_at(file: &File, offset: u64, buf: &[u8]) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let (mut offset, mut buf) = (offset, buf);
        while !buf.is_empty() {
            let n = file.seek_write(buf, offset)?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "write zero at offset",
                ));
            }
            offset += n as u64;
            buf = &buf[n..];
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_all_at(buf, offset)
    }
}

fn chunk_size_for(total: u64, workers: usize) -> u64 {
    if total <= SMALL_STREAM_THRESHOLD {
        return total;
    }
    let target_slices = (workers as u64).saturating_mul(4).max(1);
    total
        .div_ceil(target_slices)
        .clamp(MIN_CHUNK_BYTES, MAX_CHUNK_BYTES)
}

async fn download_stream_ranged(
    engine: &Engine,
    base_client: &Transport,
    spec: &StreamSpec,
    dest_path: &Path,
    max_workers: usize,
    force_ipv4: bool,
    stop: Arc<AtomicBool>,
    cancel_rx: watch::Receiver<bool>,
    bytes_counter: Arc<AtomicU64>,
    total_out: Arc<AtomicU64>,
) -> std::result::Result<u64, String> {
    let url = parse_url(&spec.url).map_err(|e| format!("Invalid stream URL: {e}"))?;
    let host = url.host_str().unwrap_or("").to_owned();
    let pool = engine
        .hosts
        .pool(&engine.db, &host)
        .await
        .map_err(|e| e.to_string())?;
    let _host_guard = pool.register_job();

    let edges = if force_ipv4 {
        base_client.edges_v4(&url).await
    } else {
        base_client.edges(&url).await
    };
    if force_ipv4 && edges.is_empty() && host.parse::<std::net::IpAddr>().is_err() {
        return Err("No reachable IPv4 edge addresses".into());
    }
    let probe_client = if edges.is_empty() {
        base_client.with_slot(0)
    } else {
        base_client.with_edges(&host, edges.clone(), 0)
    };

    let mut probe_cancel = cancel_rx.clone();
    let check = verify_stream_ranges(&probe_client, &url, &spec.headers, &stop, &mut probe_cancel).await?;
    total_out.store(check.total, Ordering::Relaxed);

    let workers_cap = if check.total <= SMALL_STREAM_THRESHOLD {
        1
    } else {
        max_workers.min(pool.fair_share()).max(1)
    };
    let chunk_size = chunk_size_for(check.total, workers_cap);
    let mut queue = VecDeque::new();
    let mut pos = 0u64;
    while pos < check.total {
        let end = (pos + chunk_size).min(check.total);
        queue.push_back((pos, end));
        pos = end;
    }

    let file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(dest_path)
        .map_err(|e| format!("Could not create temp stream file: {e}"))?;
    file.set_len(check.total)
        .map_err(|e| format!("Could not allocate temp stream file: {e}"))?;
    let file = Arc::new(file);
    let queue = Arc::new(Mutex::new(queue));
    let mut workers = JoinSet::new();

    for slot in 0..workers_cap {
        let slot_client = if edges.is_empty() {
            base_client.with_slot(slot)
        } else {
            let mut rotated = edges.clone();
            let n = rotated.len();
            rotated.rotate_left(slot % n);
            base_client.with_edges(&host, rotated, slot)
        };
        let url = url.clone();
        let headers = spec.headers.clone();
        let validator = check.validator.clone();
        let queue = queue.clone();
        let file = file.clone();
        let pool = pool.clone();
        let stop = stop.clone();
        let mut w_cancel = cancel_rx.clone();
        let bytes_counter = bytes_counter.clone();
        let engine = engine.clone();
        let total = check.total;

        workers.spawn(async move {
            let mut tries = 0u32;
            loop {
                if stop.load(Ordering::Relaxed) || *w_cancel.borrow() {
                    return Ok::<(), String>(());
                }
                if pool.capacity > 1 && pool.active_jobs() > 1 && slot >= pool.fair_share() {
                    if queue.lock().unwrap().is_empty() {
                        return Ok(());
                    }
                    if !sleep_cancelable(Duration::from_millis(50), &stop, &mut w_cancel).await {
                        return Ok(());
                    }
                    continue;
                }

                let permit = loop {
                    if stop.load(Ordering::Relaxed) || *w_cancel.borrow() {
                        return Ok(());
                    }
                    let acq = pool.semaphore.clone().acquire_owned();
                    tokio::select! {
                        _ = w_cancel.changed() => return Ok(()),
                        res = timeout(Duration::from_millis(120), acq) => {
                            if let Ok(p) = res {
                                break p.map_err(|_| "Host permit closed".to_string())?;
                            }
                        }
                    }
                };

                let next_span = queue.lock().unwrap().pop_front();
                let Some((span_start, span_end)) = next_span else {
                    drop(permit);
                    return Ok(());
                };

                let mut permit = Some(permit);
                let mut written = 0u64;
                let span_len = span_end - span_start;
                let mut req_start = span_start;
                while written < span_len {
                    if stop.load(Ordering::Relaxed) || *w_cancel.borrow() {
                        queue.lock().unwrap().push_front((req_start, span_end));
                        return Ok(());
                    }
                    let req = send_stream_request(
                        &slot_client,
                        Method::GET,
                        &url,
                        &headers,
                        Some(ByteRange::Span(req_start as i64, span_end as i64)),
                        validator.as_deref(),
                    );
                    let resp = tokio::select! {
                        _ = w_cancel.changed() => {
                            queue.lock().unwrap().push_front((req_start, span_end));
                            return Ok(());
                        }
                        res = req => res,
                    };

                    let resp = match resp {
                        Ok(r) => r,
                        Err(err) => {
                            queue.lock().unwrap().push_front((req_start, span_end));
                            drop(permit.take());
                            if tries >= 3 {
                                return Err(format!("Range request failed: {err}"));
                            }
                            tries += 1;
                            if !sleep_cancelable(Duration::from_millis(200u64 << tries), &stop, &mut w_cancel).await {
                                return Ok(());
                            }
                            break;
                        }
                    };

                    let status = resp.status().as_u16();
                    if matches!(status, 429 | 503) {
                        let delay = retry_after_delay(resp.headers(), 350u64 << tries);
                        queue.lock().unwrap().push_front((req_start, span_end));
                        drop(permit.take());
                        if tries >= 3 {
                            return Err(format!("Rate limited (HTTP {status})"));
                        }
                        tries += 1;
                        if !sleep_cancelable(delay, &stop, &mut w_cancel).await {
                            return Ok(());
                        }
                        break;
                    }
                    if status != 206 {
                        return Err(format!("Chunk returned HTTP {status} instead of 206"));
                    }
                    if is_html_content(&resp) {
                        return Err("Chunk returned HTML instead of media".into());
                    }
                    let (srv_start, srv_end, srv_total) = served_range(&resp)
                        .map_err(|e| format!("Invalid Content-Range in chunk: {e}"))?;
                    if srv_start as u64 != req_start || srv_total as u64 != total || srv_end <= srv_start {
                        return Err("Chunk Content-Range mismatch".into());
                    }
                    if let Some(expected_val) = &validator {
                        let actual_val = validator_from_headers(resp.headers());
                        if actual_val.as_ref().is_some_and(|v| v != expected_val) {
                            return Err("Resource validator changed mid-transfer".into());
                        }
                    }

                    let served_cap = (srv_end as u64).min(span_end);
                    let mut stream = resp.bytes_stream();
                    let mut chunk_err = None;
                    while req_start < served_cap {
                        if stop.load(Ordering::Relaxed) || *w_cancel.borrow() {
                            queue.lock().unwrap().push_front((req_start, span_end));
                            return Ok(());
                        }
                        let next_bytes = tokio::select! {
                            _ = w_cancel.changed() => {
                                queue.lock().unwrap().push_front((req_start, span_end));
                                return Ok(());
                            }
                            item = timeout(Duration::from_secs(12), stream.try_next()) => item,
                        };
                        match next_bytes {
                            Ok(Ok(Some(bytes))) => {
                                let remaining_in_cap = (served_cap - req_start) as usize;
                                let slice = if bytes.len() > remaining_in_cap {
                                    &bytes[..remaining_in_cap]
                                } else {
                                    &bytes[..]
                                };
                                if slice.is_empty() {
                                    continue;
                                }
                                let write_offset = req_start;
                                write_all_at(&file, write_offset, slice)
                                    .map_err(|e| format!("Disk write error: {e}"))?;
                                engine.pace(slice.len(), &stop).await;
                                let n = slice.len() as u64;
                                req_start += n;
                                written += n;
                                bytes_counter.fetch_add(n, Ordering::Relaxed);
                            }
                            Ok(Ok(None)) => {
                                if req_start < served_cap {
                                    chunk_err = Some("Truncated chunk stream".to_string());
                                }
                                break;
                            }
                            Ok(Err(e)) => {
                                chunk_err = Some(format!("Stream read error: {e}"));
                                break;
                            }
                            Err(_) => {
                                chunk_err = Some("Stream read timed out".to_string());
                                break;
                            }
                        }
                    }

                    if let Some(err) = chunk_err {
                        queue.lock().unwrap().push_front((req_start, span_end));
                        drop(permit.take());
                        if tries >= 2 {
                            return Err(err);
                        }
                        tries += 1;
                        if !sleep_cancelable(Duration::from_millis(200u64 << tries), &stop, &mut w_cancel).await {
                            return Ok(());
                        }
                        break;
                    }
                    tries = 0;
                    // If server returned a shorter 206 slice than requested, continue cleanly for remainder.
                }
                drop(permit.take());
            }
        });
    }

    let mut first_err: Option<String> = None;
    while let Some(res) = workers.join_next().await {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
                stop.store(true, Ordering::SeqCst);
            }
            Err(join_err) => {
                if first_err.is_none() {
                    first_err = Some(format!("Worker join failed: {join_err}"));
                }
                stop.store(true, Ordering::SeqCst);
            }
        }
    }
    // File handle drops only after all workers have finished & joined.
    if let Err(err) = file.sync_all() {
        first_err.get_or_insert_with(|| format!("File flush error: {err}"));
    }
    drop(file);

    if *cancel_rx.borrow() {
        return Err("cancelled".into());
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    if bytes_counter.load(Ordering::Relaxed) < check.total {
        return Err("Incomplete stream transfer".into());
    }
    Ok(check.total)
}

pub fn build_ffmpeg_mux_args(
    plan: &AccelPlan,
    video_tmp: Option<&Path>,
    audio_tmp: Option<&Path>,
    output_path: &Path,
) -> Result<Vec<String>> {
    let mut args = vec!["-y".to_string(), "-hide_banner".to_string(), "-loglevel".to_string(), "error".to_string()];
    match plan {
        AccelPlan::VideoDual { format, .. } => {
            let v = video_tmp.context("Missing temp video")?;
            let a = audio_tmp.context("Missing temp audio")?;
            args.extend([
                "-i".into(),
                v.to_string_lossy().into_owned(),
                "-i".into(),
                a.to_string_lossy().into_owned(),
                "-c".into(),
                "copy".into(),
            ]);
            if format == "mp4" {
                args.extend(["-movflags".into(), "+faststart".into()]);
            }
        }
        AccelPlan::VideoSingle { format, .. } => {
            let v = video_tmp.context("Missing temp video")?;
            args.extend([
                "-i".into(),
                v.to_string_lossy().into_owned(),
                "-c".into(),
                "copy".into(),
            ]);
            if format == "mp4" {
                args.extend(["-movflags".into(), "+faststart".into()]);
            }
        }
        AccelPlan::AudioOnly { audio, format } => {
            let a = audio_tmp.context("Missing temp audio")?;
            args.extend(["-i".into(), a.to_string_lossy().into_owned(), "-vn".into()]);
            let codec = audio.acodec.as_deref().unwrap_or("").to_ascii_lowercase();
            let ext = audio.ext.as_deref().unwrap_or("").to_ascii_lowercase();
            match format.as_str() {
                "m4a" => {
                    if (ext == "m4a" || ext == "mp4" || ext == "aac")
                        && (codec.is_empty() || codec.starts_with("mp4a") || codec.starts_with("aac"))
                    {
                        args.extend(["-c:a".into(), "copy".into(), "-movflags".into(), "+faststart".into()]);
                    } else {
                        args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "256k".into(), "-movflags".into(), "+faststart".into()]);
                    }
                }
                "opus" => {
                    if codec.starts_with("opus") {
                        args.extend(["-c:a".into(), "copy".into()]);
                    } else {
                        args.extend(["-c:a".into(), "libopus".into(), "-b:a".into(), "160k".into()]);
                    }
                }
                "mp3" => {
                    args.extend(["-c:a".into(), "libmp3lame".into(), "-q:a".into(), "0".into()]);
                }
                "wav" => {
                    args.extend(["-c:a".into(), "pcm_s16le".into()]);
                }
                other => bail!("Unsupported audio format {other}"),
            }
        }
    }
    args.push(output_path.to_string_lossy().into_owned());
    Ok(args)
}

async fn run_ffmpeg_mux(
    ffmpeg_bin: &Path,
    args: &[String],
    cancel_rx: &mut watch::Receiver<bool>,
) -> std::result::Result<(), String> {
    if *cancel_rx.borrow() {
        return Err("cancelled".into());
    }
    let mut cmd = Command::new(ffmpeg_bin);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start ffmpeg: {e}"))?;
    let pid = child.id();
    let mut wait_task = tokio::spawn(async move { child.wait_with_output().await });
    tokio::select! {
        res = &mut wait_task => {
            return match res {
                Ok(Ok(out)) if out.status.success() => Ok(()),
                Ok(Ok(out)) => {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    Err(format!("ffmpeg mux failed: {}", stderr.trim()))
                }
                Ok(Err(e)) => Err(format!("ffmpeg wait failed: {e}")),
                Err(e) => Err(format!("ffmpeg task failed: {e}")),
            };
        }
        _ = async {
            loop {
                if *cancel_rx.borrow() {
                    break;
                }
                if cancel_rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        } => {}
    }
    #[cfg(windows)]
    if let Some(pid) = pid {
        let mut tk = Command::new("taskkill");
        tk.creation_flags(CREATE_NO_WINDOW);
        let _ = tk.args(["/F", "/T", "/PID", &pid.to_string()]).status().await;
    }
    #[cfg(unix)]
    if let Some(pid) = pid {
        if let Ok(pgid) = i32::try_from(pid) {
            unsafe {
                if libc::killpg(pgid, libc::SIGTERM) != 0 {
                    let _ = libc::kill(pgid, libc::SIGTERM);
                }
            }
        }
    }
    if tokio::time::timeout(Duration::from_millis(500), &mut wait_task)
        .await
        .is_err()
    {
        #[cfg(unix)]
        if let Some(pid) = pid {
            if let Ok(pgid) = i32::try_from(pid) {
                unsafe {
                    let _ = libc::killpg(pgid, libc::SIGKILL);
                }
            }
        }
        wait_task.abort();
    }
    Err("cancelled".into())
}

#[allow(clippy::too_many_arguments)]
pub async fn try_parallel_media_download(
    job_id: i64,
    engine: &Engine,
    plan: &AccelPlan,
    ffmpeg_bin: &Path,
    staging_dir: &Path,
    staged_output: &Path,
    force_ipv4: bool,
    stall_policy: StallPolicy,
    counters: Arc<AccelCounters>,
    cancel_rx: watch::Receiver<bool>,
    on_tick: impl Fn(u64, u64, bool) + Send + Sync + 'static,
) -> ParallelOutcome {
    let client = engine.http_client();
    let stop = Arc::new(AtomicBool::new(false));
    let initial_combined = plan.combined_known_bytes();
    let (v_spec, a_spec) = match plan {
        AccelPlan::VideoDual { video, audio, .. } => (Some(video.clone()), Some(audio.clone())),
        AccelPlan::VideoSingle { video, .. } => (Some(video.clone()), None),
        AccelPlan::AudioOnly { audio, .. } => (None, Some(audio.clone())),
    };
    let is_dual = v_spec.is_some() && a_spec.is_some();

    let v_tmp = v_spec
        .as_ref()
        .map(|v| staging_dir.join(format!("v_tmp.{}", v.ext.as_deref().unwrap_or("bin"))));
    let a_tmp = a_spec
        .as_ref()
        .map(|a| staging_dir.join(format!("a_tmp.{}", a.ext.as_deref().unwrap_or("bin"))));

    let v_bytes = Arc::new(AtomicU64::new(0));
    let a_bytes = Arc::new(AtomicU64::new(0));
    let v_total = Arc::new(AtomicU64::new(0));
    let a_total = Arc::new(AtomicU64::new(0));

    let mut tasks: JoinSet<std::result::Result<(), String>> = JoinSet::new();
    if let (Some(v), Some(vp)) = (v_spec, v_tmp.clone()) {
        let e = engine.clone();
        let c = client.clone();
        let st = stop.clone();
        let crx = cancel_rx.clone();
        let vb = v_bytes.clone();
        let vt = v_total.clone();
        tasks.spawn(async move {
            download_stream_ranged(
                &e,
                &c,
                &v,
                &vp,
                VIDEO_WORKERS_CEILING,
                force_ipv4,
                st,
                crx,
                vb,
                vt,
            )
            .await
            .map(|_| ())
        });
    }
    if let (Some(a), Some(ap)) = (a_spec, a_tmp.clone()) {
        let e = engine.clone();
        let c = client.clone();
        let st = stop.clone();
        let crx = cancel_rx.clone();
        let ab = a_bytes.clone();
        let at = a_total.clone();
        tasks.spawn(async move {
            download_stream_ranged(
                &e,
                &c,
                &a,
                &ap,
                AUDIO_WORKERS_CEILING,
                force_ipv4,
                st,
                crx,
                ab,
                at,
            )
            .await
            .map(|_| ())
        });
    }

    let started = Instant::now();
    let mut last_progress_at = started;
    let mut last_bytes = 0u64;
    let mut rate_window_at = started;
    let mut rate_window_bytes = 0u64;
    let mut tick = tokio::time::interval(Duration::from_millis(180));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut dl_err: Option<String> = None;
    let mut retry_ipv4 = false;
    let mut cancel_watch = cancel_rx.clone();

    loop {
        tokio::select! {
            biased;
            _ = cancel_watch.changed() => {
                stop.store(true, Ordering::SeqCst);
                while tasks.join_next().await.is_some() {}
                return ParallelOutcome::Cancelled;
            }
            res = tasks.join_next() => {
                match res {
                    Some(Ok(Ok(()))) => {
                        if tasks.is_empty() {
                            break;
                        }
                    }
                    Some(Ok(Err(e))) => {
                        dl_err.get_or_insert(e);
                        stop.store(true, Ordering::SeqCst);
                    }
                    Some(Err(e)) => {
                        dl_err.get_or_insert_with(|| format!("Stream task aborted: {e}"));
                        stop.store(true, Ordering::SeqCst);
                    }
                    None => break,
                }
            }
            _ = tick.tick() => {
                let vb = v_bytes.load(Ordering::Relaxed);
                let ab = a_bytes.load(Ordering::Relaxed);
                let vt = v_total.load(Ordering::Relaxed);
                let at = a_total.load(Ordering::Relaxed);
                counters.video_bytes.store(vb, Ordering::Relaxed);
                counters.audio_bytes.store(ab, Ordering::Relaxed);
                if vt > 0 { counters.video_total.store(vt, Ordering::Relaxed); }
                if at > 0 { counters.audio_total.store(at, Ordering::Relaxed); }

                let rec = counters.received();
                let comb = counters.total(initial_combined, is_dual);
                let now = Instant::now();
                if rec > last_bytes {
                    last_progress_at = now;
                    last_bytes = rec;
                }

                on_tick(rec, comb, false);
                (engine.telemetry_sink)(&Snapshot {
                    id: job_id,
                    protocol: "HTTP multi-stream",
                    ips: 1,
                    active: tasks.len().max(1),
                    stolen: 0,
                    recycled: 0,
                    depth: tasks.len().max(1),
                    received: rec,
                    elapsed_ms: started.elapsed().as_millis().max(1) as u64,
                });

                let uncapped = engine.speed.load(Ordering::Relaxed) == 0;
                if uncapped && started.elapsed() >= stall_policy.startup_grace {
                    let remaining = comb.saturating_sub(rec);
                    if last_progress_at.elapsed() >= stall_policy.stall_timeout && remaining > 0 {
                        retry_ipv4 = !force_ipv4;
                        dl_err = Some("Confirmed transfer stall".into());
                        stop.store(true, Ordering::SeqCst);
                    } else if rate_window_at.elapsed() >= stall_policy.stall_timeout {
                        let secs = rate_window_at.elapsed().as_secs_f64().max(0.1);
                        let bps = rec.saturating_sub(rate_window_bytes) as f64 / secs;
                        if bps < stall_policy.low_rate_bps as f64 && remaining > 1_000_000 {
                            retry_ipv4 = !force_ipv4;
                            dl_err = Some("Sustained low throughput".into());
                            stop.store(true, Ordering::SeqCst);
                        } else {
                            rate_window_at = now;
                            rate_window_bytes = rec;
                        }
                    }
                }
            }
        }
    }

    // Always wait for all workers to finish before touching staging or returning.
    while let Some(res) = tasks.join_next().await {
        if let Ok(Err(e)) = res {
            dl_err.get_or_insert(e);
        }
    }

    if *cancel_rx.borrow() {
        return ParallelOutcome::Cancelled;
    }

    counters
        .video_bytes
        .store(v_bytes.load(Ordering::Relaxed), Ordering::Relaxed);
    counters
        .audio_bytes
        .store(a_bytes.load(Ordering::Relaxed), Ordering::Relaxed);
    if v_total.load(Ordering::Relaxed) > 0 {
        counters
            .video_total
            .store(v_total.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    if a_total.load(Ordering::Relaxed) > 0 {
        counters
            .audio_total
            .store(a_total.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    if let Some(reason) = dl_err {
        return ParallelOutcome::Fallback(FallbackSignal { reason, retry_ipv4 });
    }

    let rec = counters.received();
    let comb = counters.total(initial_combined, is_dual);
    counters.stage.store(1, Ordering::Relaxed);
    on_tick(rec, comb, true);
    (engine.telemetry_sink)(&Snapshot {
        id: job_id,
        protocol: "ffmpeg mux",
        ips: 1,
        active: 1,
        stolen: 0,
        recycled: 0,
        depth: 1,
        received: rec,
        elapsed_ms: started.elapsed().as_millis().max(1) as u64,
    });

    let args = match build_ffmpeg_mux_args(plan, v_tmp.as_deref(), a_tmp.as_deref(), staged_output) {
        Ok(a) => a,
        Err(e) => {
            return ParallelOutcome::Fallback(FallbackSignal {
                reason: e.to_string(),
                retry_ipv4: false,
            })
        }
    };

    let mut mux_cancel = cancel_rx.clone();
    match run_ffmpeg_mux(ffmpeg_bin, &args, &mut mux_cancel).await {
        Ok(()) => {
            counters.stage.store(2, Ordering::Relaxed);
            on_tick(rec, comb, true);
            ParallelOutcome::Completed {
                staged_path: staged_output.to_path_buf(),
                received_bytes: rec,
            }
        }
        Err(err) if err == "cancelled" => ParallelOutcome::Cancelled,
        Err(reason) => ParallelOutcome::Fallback(FallbackSignal {
            reason,
            retry_ipv4: false,
        }),
    }
}
