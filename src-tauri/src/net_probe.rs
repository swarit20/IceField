use serde::Serialize;
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{Emitter, Manager, State};
use tokio_util::sync::CancellationToken;

const STREAM_COUNT: usize = 6;
const SPEED_TEST_DURATION_MS: u64 = 20_000;
const TICK_INTERVAL_MS: u64 = 250;
const WARMUP_DISCARD_SECS: f64 = 2.0;
// Provider-operated OVH OpenSpeedTest and public LibreSpeed measurement routes.
struct Server {
    city: &'static str,
    base: &'static str,
    openspeedtest: bool,
}
const SERVERS: &[Server] = &[
    Server {city:"Mumbai", base:"https://bom1-ynm1.speedtest.network.ovh.net/speedtest", openspeedtest:true},
    Server {city:"Tokyo", base:"https://librespeed.a573.net/backend", openspeedtest:false},
    Server {city:"Prague", base:"https://speedtest.cesnet.cz/backend", openspeedtest:false},
    Server {city:"Frankfurt", base:"https://fra.speedtest.clouvider.net/backend", openspeedtest:false},
    Server {city:"New York", base:"https://nyc.speedtest.clouvider.net/backend", openspeedtest:false},
];

static SEED_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_seed(worker_id: usize) -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let seq = SEED_SEQ.fetch_add(1, Ordering::Relaxed);
    nanos ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ ((worker_id as u64 + 1).rotate_left(29))
}

#[derive(Default)]
pub struct SpeedTestState {
    generation: AtomicU64,
    active_cancel: Mutex<Option<CancellationToken>>,
    cooldowns: Mutex<std::collections::HashMap<usize, Instant>>,
}

#[derive(Clone, Serialize)]
pub struct SpeedTestTick {
    pub test_id: u64,
    /// Bytes/sec (frontend formats as Mbps or MB/s via unit preference)
    pub bps: f64,
    /// Instantaneous megabits/sec: (bytes_delta * 8.0) / (elapsed_secs * 1_000_000.0)
    pub mbps: f64,
    /// Peak bytes/sec observed during the test
    pub peak_bps: f64,
    /// Sustained bytes per second after warmup, including stalls.
    pub avg_bps: f64,
    pub elapsed_ms: u64,
    pub done: bool,
    pub cancelled: bool,
}

#[allow(clippy::too_many_arguments)]
fn emit_speed_tick(
    app: Option<&tauri::AppHandle>,
    test_id: u64,
    bps: f64,
    mbps: f64,
    peak_bps: f64,
    avg_bps: f64,
    elapsed_ms: u64,
    done: bool,
    cancelled: bool,
) {
    let Some(app) = app else { return; };
    if !app.webview_windows().is_empty() {
        let _ = app.emit(
            "speed-test-tick",
            SpeedTestTick {
                test_id,
                bps,
                mbps,
                peak_bps,
                avg_bps,
                elapsed_ms,
                done,
                cancelled,
            },
        );
    }
}

impl Server {
    fn download_url(&self, chunks: usize, seed: u64) -> String {
        let base = self.base;
        if self.openspeedtest { format!("{base}/downloading?r={seed}") }
        else { format!("{base}/garbage.php?ckSize={chunks}&r={seed}") }
    }
    fn upload_url(&self) -> String {
        format!("{}/{}?r={}", self.base, if self.openspeedtest {"upload"} else {"empty.php"}, next_seed(0))
    }
}

fn accepts_data(response: &reqwest::Response) -> bool {
    response.status().is_success() && response.headers().get("content-type")
        .and_then(|v| v.to_str().ok()).is_some_and(|mime| {
            matches!(mime.split(';').next().unwrap_or("").trim(), "application/octet-stream" | "application/x-random" | "application/download")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "uses the public speed test endpoints for a full measurement"]
    fn measure_public_payload() {
        let report = tokio::runtime::Runtime::new().unwrap()
            .block_on(measure_speed(None, &SpeedTestState::default())).unwrap();
        eprintln!("Speed test report: {}", serde_json::to_string(&report).unwrap());
        assert!(report.download_bytes > 0);
    }

    #[test]
    #[ignore = "bounded live speed-test provider check"]
    fn repeat_public_measurements() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let client = reqwest::Client::builder().timeout(Duration::from_secs(6)).build().unwrap();
            for round in 1..=3 {
                let mut probes = tokio::task::JoinSet::new();
                for server in SERVERS {
                    let client = client.clone();
                    probes.spawn(async move {
                        let mut response = client.get(server.download_url(1, next_seed(0))).header("range","bytes=0-16383").send().await.ok()?;
                        if !accepts_data(&response) || response.chunk().await.ok().flatten()?.is_empty() {return None;}
                        drop(response);
                        let resp = client.post(server.upload_url()).header("content-type","application/octet-stream")
                            .body(vec![0u8; 16384]).send().await.ok()?;
                        (resp.status().is_success() && resp.bytes().await.ok()?.len() <= 64).then_some(server.city)
                    });
                }
                let mut ready = Vec::new();
                while let Some(result) = probes.join_next().await { if let Some(city) = result.unwrap() {ready.push(city);} }
                eprintln!("Round {round}, download and upload verified: {ready:?}");
                assert!(!ready.is_empty());
            }
        });
    }
}

fn cooldown(response: &reqwest::Response) -> Duration {
    let seconds = response.headers().get("retry-after").and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok()).unwrap_or(60);
    Duration::from_secs(seconds.clamp(1, 86_400))
}

async fn tcp_probe_once(addr: &str) -> Result<u64, String> {
    use tokio::io::AsyncWriteExt;
    let start = Instant::now();
    let mut stream = tokio::time::timeout(
        Duration::from_millis(1200),
        tokio::net::TcpStream::connect(addr),
    )
    .await
    .map_err(|_| format!("Timed out reaching {addr}"))?
    .map_err(|e| e.to_string())?;
    let elapsed = start.elapsed().as_millis().max(1) as u64;
    let _ = stream.set_nodelay(true);
    let _ = stream.shutdown().await;
    drop(stream);
    Ok(elapsed)
}

async fn tcp_ping(addr: &str) -> Result<u64, String> {
    let first = tcp_probe_once(addr).await?;
    let mut samples = vec![first];
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(12)).await;
        if let Ok(ms) = tcp_probe_once(addr).await {
            samples.push(ms);
        }
    }
    samples.sort_unstable();
    Ok(samples[samples.len() / 2])
}

#[tauri::command]
pub async fn measure_ping() -> Result<(u64, &'static str), String> {
    match tcp_ping("1.1.1.1:443").await {
        Ok(ms) => Ok((ms, "Cloudflare (1.1.1.1)")),
        Err(first_err) => tcp_ping("8.8.8.8:443")
            .await
            .map(|ms| (ms, "Google (8.8.8.8)"))
            .map_err(|second_err| format!("{first_err}; fallback failed: {second_err}")),
    }
}

#[tauri::command]
pub async fn cancel_speed_test(state: State<'_, SpeedTestState>) -> Result<(), String> {
    state.generation.fetch_add(1, Ordering::SeqCst);
    if let Some(token) = state.active_cancel.lock().unwrap().take() {
        token.cancel();
    }
    Ok(())
}

#[tauri::command]
pub async fn run_speed_test(
    app: tauri::AppHandle,
    state: State<'_, SpeedTestState>,
) -> Result<SpeedReport, String> {
    measure_speed(Some(&app), &state).await
}

async fn measure_speed(app: Option<&tauri::AppHandle>, state: &SpeedTestState) -> Result<SpeedReport, String> {
    let my_gen = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = CancellationToken::new();
    if let Some(prev) = state
        .active_cancel
        .lock()
        .unwrap()
        .replace(cancel.clone())
    {
        prev.cancel();
    }

    // One pooled client per stream (HTTP/2 + HTTP/1.1 fallback) ensures 6 distinct TCP congestion windows without total-duration request timeouts
    let mut clients = Vec::with_capacity(STREAM_COUNT);
    for _ in 0..STREAM_COUNT {
        let client = reqwest::Client::builder()
            .tcp_nodelay(true)
            .pool_max_idle_per_host(2)
            .connect_timeout(Duration::from_millis(5000))
            .read_timeout(Duration::from_secs(5))
            .user_agent("SignalField-SpeedProbe/0.2")
            .build()
            .map_err(|e| e.to_string())?;
        clients.push(client);
    }

    let measurement = clients[0].clone();
    let mut probe_bytes = 0u64;
    let download_bytes = Arc::new(AtomicU64::new(0));
    let mut probes = tokio::task::JoinSet::new();
    for (idx, server) in SERVERS.iter().enumerate() {
        if state.cooldowns.lock().unwrap().get(&idx).is_some_and(|until| *until > Instant::now()) { continue; }
        let probe = measurement.clone();
        probes.spawn(async move {
            let start = Instant::now();
            let mut response = probe.get(server.download_url(1, next_seed(idx))).header("range","bytes=0-16383").timeout(Duration::from_secs(4)).send().await.ok()?;
            if response.status().as_u16() == 429 {
                return Some((idx, Err(cooldown(&response))));
            }
            if !accepts_data(&response) { return None; }
            let chunk = response.chunk().await.ok().flatten()?;
            if chunk.is_empty() { return None; }
            Some((idx, Ok((start.elapsed(), chunk.len() as u64))))
        });
    }
    let mut routes = Vec::new();
    while let Some(probe) = cancel.run_until_cancelled(probes.join_next()).await
        .ok_or("Speed test cancelled")? {
        if let Ok(Some((idx, result))) = probe {
            match result {
                Ok((time, bytes)) => { probe_bytes += bytes; routes.push((time, idx)); }
                Err(wait) => { state.cooldowns.lock().unwrap().insert(idx, Instant::now() + wait); }
            }
        }
    }
    routes.sort_unstable();
    for (_, idx) in routes {
        let server = &SERVERS[idx];
        let latency_ms = cancel.run_until_cancelled(idle_latency(&measurement, server)).await.ok_or("Speed test cancelled")?;
        match download_run(app, &cancel, state, my_gen, &clients, server, &download_bytes).await {
            Ok(download_bps) => {
                let (upload_bps, upload_bytes) = cancel.run_until_cancelled(upload_rate(&measurement, server)).await.ok_or("Speed test cancelled")?;
                return Ok(SpeedReport { download_bps, upload_bps, latency_ms, server: server.city, probe_bytes, download_bytes: download_bytes.load(Ordering::Relaxed), upload_bytes });
            }
            Err(_) if cancel.is_cancelled() => return Err("Speed test cancelled".into()),
            Err(wait) => { state.cooldowns.lock().unwrap().insert(idx, Instant::now() + wait); }
        }
    }
    Err("Test servers are busy or unreachable. Try again in a minute.".into())
}

async fn download_run(app: Option<&tauri::AppHandle>, parent: &CancellationToken, state: &SpeedTestState,
    my_gen: u64, clients: &[reqwest::Client], server: &'static Server, total_bytes: &Arc<AtomicU64>) -> Result<f64, Duration> {
    let cancel = parent.child_token();
    let retry_secs = Arc::new(AtomicU64::new(20));
    let initial_bytes = total_bytes.load(Ordering::Relaxed);
    let deadline = Duration::from_millis(SPEED_TEST_DURATION_MS);
    let started = Instant::now();

    let mut handles = Vec::with_capacity(STREAM_COUNT);
    for (worker_id, client) in clients.iter().cloned().enumerate() {
        let retry_secs = retry_secs.clone();
        let bytes = total_bytes.clone();
        let token = cancel.clone();
        handles.push(tokio::spawn(async move {
            // Spread connection setup over the warmup interval.
            if worker_id > 0
                && token
                    .run_until_cancelled(tokio::time::sleep(Duration::from_millis(
                        (worker_id as u64) * 40,
                    )))
                    .await
                    .is_none()
            {
                return;
            }

            let mut fail_streak = 0u8;

            loop {
                if token.is_cancelled() || started.elapsed() >= deadline {
                    break;
                }

                let seed = next_seed(worker_id);
                let url = server.download_url(24, seed);

                let Some(resp_res) = token.run_until_cancelled(client.get(&url).send()).await else {
                    break;
                };

                let Ok(mut resp) = resp_res else {
                    fail_streak = fail_streak.saturating_add(1);
                    if fail_streak >= 2 {
                        break;
                    }
                    let _ = token
                        .run_until_cancelled(tokio::time::sleep(Duration::from_millis(150)))
                        .await;
                    continue;
                };

                if !accepts_data(&resp) {
                    if resp.status().as_u16() == 429 {
                        retry_secs.fetch_max(cooldown(&resp).as_secs(), Ordering::Relaxed);
                    }
                    token.cancel();
                    break;
                }

                let mut received = false;
                loop {
                    if token.is_cancelled() || started.elapsed() >= deadline {
                        break;
                    }
                    let Some(chunk_res) = token
                        .run_until_cancelled(tokio::time::timeout(
                            Duration::from_millis(3500),
                            resp.chunk(),
                        ))
                        .await
                    else {
                        break;
                    };
                    match chunk_res {
                        Ok(Ok(Some(chunk))) => {
                            received |= !chunk.is_empty();
                            fail_streak = 0;
                            bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                        }
                        Ok(Ok(None)) => {
                            if !received { fail_streak += 1; }
                            break;
                        }
                        _ => {
                            fail_streak = fail_streak.saturating_add(1);
                            break;
                        }
                    }
                }
                if fail_streak >= 2 { break; }
            }
        }));
    }

    let mut prev_bytes = 0u64;
    let mut prev_at = started;
    let mut smooth_bps = 0.0f64;
    let mut peak_bps = 0.0f64;
    let mut avg_bps = 0.0f64;
    let mut baseline = None;

    loop {
        let sleep_cancelled = cancel
            .run_until_cancelled(tokio::time::sleep(Duration::from_millis(TICK_INTERVAL_MS)))
            .await
            .is_none();
        let superseded = state.generation.load(Ordering::SeqCst) != my_gen;

        if sleep_cancelled || superseded {
            cancel.cancel();
            if !superseded {
                emit_speed_tick(
                    app,
                    my_gen,
                    0.0,
                    0.0,
                    peak_bps,
                    avg_bps,
                    started.elapsed().as_millis() as u64,
                    true,
                    true,
                );
            }
            for h in handles {
                h.abort();
            }
            return Err(Duration::from_secs(retry_secs.load(Ordering::Relaxed)));
        }

        let now = Instant::now();
        let dt = (now - prev_at).as_secs_f64().max(0.01);
        let cur = total_bytes.load(Ordering::Relaxed) - initial_bytes;
        let delta_bytes = cur.saturating_sub(prev_bytes);
        prev_bytes = cur;
        prev_at = now;

        let inst_mbps = (delta_bytes as f64 * 8.0) / (dt * 1_000_000.0);
        let inst_bps = (inst_mbps * 1_000_000.0) / 8.0;
        let elapsed = started.elapsed();
        let elapsed_secs = elapsed.as_secs_f64();

        if (cur == 0 && elapsed >= Duration::from_secs(6)) || (elapsed < deadline && handles.iter().all(|h| h.is_finished())) {
            cancel.cancel();
            emit_speed_tick(
                app,
                my_gen,
                0.0,
                0.0,
                0.0,
                0.0,
                elapsed.as_millis() as u64,
                true,
                true,
            );
            for handle in handles {
                handle.abort();
            }
            return Err(Duration::from_secs(retry_secs.load(Ordering::Relaxed)));
        }

        if elapsed_secs >= WARMUP_DISCARD_SECS && cur > 0 {
            let (start, bytes) = *baseline.get_or_insert((now, cur));
            if now > start {
                avg_bps = (cur - bytes) as f64 / (now - start).as_secs_f64();
            }
        }

        smooth_bps = if smooth_bps <= 0.0 {
            inst_bps
        } else {
            smooth_bps * 0.25 + inst_bps * 0.75
        };
        if inst_bps > peak_bps {
            peak_bps = inst_bps;
        }

        let finished = elapsed >= deadline;
        let live_bps = if finished { 0.0 } else { smooth_bps };
        let live_mbps = (live_bps * 8.0) / 1_000_000.0;
        emit_speed_tick(
            app,
            my_gen,
            live_bps,
            live_mbps,
            peak_bps,
            avg_bps,
            elapsed.as_millis() as u64,
            finished,
            false,
        );

        if finished {
            break;
        }
    }

    for h in handles {
        h.abort();
    }
    if avg_bps > 0.0 { Ok(avg_bps) } else { Err(Duration::from_secs(20)) }
}

#[derive(Serialize)]
pub struct SpeedReport {
    probe_bytes: u64,
    download_bytes: u64,
    upload_bytes: u64,
    server: &'static str,
    download_bps: f64,
    upload_bps: Option<f64>,
    latency_ms: Option<u64>,
}

async fn idle_latency(client: &reqwest::Client, server: &Server) -> Option<u64> {
    let mut samples = Vec::new();
    for i in 0..4 {
        let start = Instant::now();
        let req = if server.openspeedtest { client.head(server.download_url(1, next_seed(i))) }
            else { client.get(server.upload_url()) };
        let resp = req.timeout(Duration::from_secs(2)).send().await.ok()?.error_for_status().ok()?;
        if resp.bytes().await.ok()?.len() > 64 { return None; }
        if i > 0 { samples.push(start.elapsed().as_millis() as u64); }
    }
    samples.sort_unstable();
    Some(samples[1])
}

async fn upload_rate(client: &reqwest::Client, server: &Server) -> (Option<f64>, u64) {
    let payload = bytes::Bytes::from(vec![0u8; 512 * 1024]);
    let start = Instant::now();
    let lane = || async {
        let mut bytes = 0usize;
        while start.elapsed() < Duration::from_secs(5) {
            let response = client.post(server.upload_url())
                .header("content-type", "application/octet-stream")
                .body(payload.clone()).timeout(Duration::from_secs(8)).send().await;
            match response {
                Ok(r) if r.status().is_success() => {
                    if !r.bytes().await.is_ok_and(|body| body.len() <= 64) { break; }
                    bytes += payload.len();
                }
                _ => break,
            }
        }
        bytes
    };
    let counts = futures_util::future::join_all((0..4).map(|_| lane())).await;
    let bytes: usize = counts.into_iter().sum();
    ((bytes > 0).then(|| bytes as f64 / start.elapsed().as_secs_f64()), bytes as u64)
}
