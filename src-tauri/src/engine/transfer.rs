use super::{
    disk, http,
    pipeline::Writer,
    quota::{Claim, Lease, WaveClaim},
    telemetry::Controller,
    transport::Transport,
    Engine, Task,
};
use anyhow::{anyhow, ensure, Result};
use bytes::BytesMut;
use futures_util::TryStreamExt;
use reqwest::{
    header::{CONTENT_ENCODING, ETAG, LAST_MODIFIED},
    Method,
};
use std::net::SocketAddr;
use std::{
    fs::File,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    task::JoinSet,
    time::{sleep, timeout, Instant},
};

#[derive(Debug)]
struct Transient {
    message: String,
    delay: Option<Duration>,
}
impl Transient {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            delay: None,
        }
    }
    fn with_delay(message: impl Into<String>, delay: Option<Duration>) -> Self {
        Self {
            message: message.into(),
            delay,
        }
    }
}
impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Transient {}

fn retry_jitter_ms(slot: i64, tries: u32) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64;
    (nanos.wrapping_add((slot as u64).wrapping_mul(37)).wrapping_add((tries as u64).wrapping_mul(73))) % 250
}

fn retry_after_delay(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let raw = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs.min(10)));
    }
    let dt = time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc2822).ok()?;
    let secs = (dt.unix_timestamp() - time::OffsetDateTime::now_utc().unix_timestamp()).clamp(0, 10) as u64;
    Some(Duration::from_secs(secs))
}
#[derive(Debug)]
struct Recycle;
impl std::fmt::Display for Recycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Slow socket recycled")
    }
}
impl std::error::Error for Recycle {}
enum Step {
    Done,
    Paused,
    Limit,
    Yield,
}
impl Engine {
    pub(super) async fn run(
        &self,
        t: Task,
        file: Arc<File>,
        stop: Arc<AtomicBool>,
    ) -> Result<&'static str> {
        let mut workers = JoinSet::new();
        let t = Arc::new(t);
        let cap = if t.ranged { t.threads as usize } else { 1 };
        let origin = Arc::new(self.client.target(&t.url));
        let edges = Arc::new(tokio::sync::OnceCell::new());
        {
            let client = self.client.clone();
            let origin = origin.clone();
            let edges = edges.clone();
            let warmup = tokio::spawn(async move {
                let _ = edges.get_or_init(|| client.edges(&origin)).await;
            });
            // Brief edge-IP ranking head start so initial workers spread across CDN Anycast edges.
            if t.ranged && cap > 4 {
                let _ = timeout(Duration::from_millis(250), warmup).await;
            }
        }
        let writer = Writer::start(self.clone(), t.id, file.clone(), t.stats.clone());
        let mut controller = Controller::new(cap);
        let mut launched = 0;
        let mut target = if t.adaptive { cap.min((cap / 2).max(8)) } else { cap };
        let host = origin.host_str().unwrap_or("");
        let pool = self.hosts.pool(&self.db, host).await?;
        let _host_job = pool.register_job();
        let done = Arc::new(AtomicBool::new(false));
        let mut initial_work: Vec<Option<(tokio::sync::OwnedSemaphorePermit, Lease)>> =
            (0..target).map(|_| None).collect();
        let mut tick = Instant::now() + Duration::from_millis(85);
        let mut error = None;
        let mut limited = false;
        if !stop.load(Ordering::Relaxed) {
            let initial_limit = target.min(pool.fair_share());
            let mut initial_permits = Vec::with_capacity(initial_limit);
            while initial_permits.len() < initial_limit {
                let Ok(permit) = pool.semaphore.clone().try_acquire_owned() else {
                    break;
                };
                initial_permits.push(permit);
            }
            if !initial_permits.is_empty() {
                match self.claim_wave(&t, initial_permits.len()).await {
                    Ok(WaveClaim::Work(leases)) => {
                        for ((slot, lease), permit) in
                            leases.into_iter().zip(initial_permits.into_iter())
                        {
                            if let Some(cell) = initial_work.get_mut(slot as usize) {
                                *cell = Some((permit, lease));
                            }
                        }
                    }
                    Ok(WaveClaim::Limit) => {
                        limited = true;
                        stop.store(true, Ordering::SeqCst);
                    }
                    Ok(WaveClaim::Empty) => {}
                    Err(e) => {
                        error = Some(e);
                        stop.store(true, Ordering::SeqCst);
                    }
                }
            }
        }
        loop {
            while launched < target && !stop.load(Ordering::Relaxed) {
                let slot = launched;
                launched += 1;
                let initial = initial_work.get_mut(slot).and_then(Option::take);
                let (e, t, s, d, w, addresses, origin, pool) = (
                    self.clone(),
                    t.clone(),
                    stop.clone(),
                    done.clone(),
                    writer.clone(),
                    edges.clone(),
                    origin.clone(),
                    pool.clone(),
                );
                workers.spawn(async move {
                    let peers: &[SocketAddr] = addresses.get().map(Vec::as_slice).unwrap_or(&[]);
                    e.worker(
                        &t,
                        &s,
                        &d,
                        slot as i64,
                        w,
                        origin.host_str().unwrap_or(""),
                        peers,
                        pool,
                        initial,
                    )
                    .await
                });
            }
            if stop.load(Ordering::Relaxed) && initial_work.iter().any(Option::is_some) {
                for (permit, lease) in initial_work.iter_mut().filter_map(Option::take) {
                    drop(permit);
                    let _ = self.release_unused_lease(lease.chunk).await;
                }
            }
            if workers.is_empty() {
                break;
            }
            if Instant::now() >= tick {
                if t.ranged
                    && t.stats
                        .slots
                        .iter()
                        .any(|s| s.tail_ready.swap(false, Ordering::Relaxed))
                {
                    if let Err(e) = self.prepare_tail(&t).await {
                        error = Some(e);
                        stop.store(true, Ordering::SeqCst);
                    }
                }
                target = controller.tick(
                    &t.stats,
                    launched,
                    cap,
                    t.adaptive,
                    self.speed.load(Ordering::Relaxed) > 0,
                );
                (self.telemetry_sink)(&t.stats.snapshot(t.id));
                tick = Instant::now() + Duration::from_millis(85);
            }
            let Ok(Some(r)) = tokio::time::timeout_at(tick, workers.join_next()).await else {
                continue;
            };
            match r {
                Ok(Ok(Step::Limit)) => {
                    limited = true;
                    stop.store(true, Ordering::SeqCst);
                }
                Ok(Ok(Step::Done)) => {
                    done.store(true, Ordering::Release);
                }
                Ok(Ok(_)) => {}
                other => {
                    stop.store(true, Ordering::SeqCst);
                    if error.is_none() {
                        error = Some(match other {
                            Ok(Err(e)) => e,
                            Err(e) => e.into(),
                            _ => unreachable!(),
                        })
                    }
                }
            }
        }
        (self.telemetry_sink)(&t.stats.snapshot(t.id));
        drop(writer);
        if let Some(e) = error {
            return Err(e);
        }
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM chunks WHERE download_id=? AND next_byte<end_byte",
        )
        .bind(t.id)
        .fetch_one(&self.db)
        .await?;
        if pending > 0 {
            return Ok(if limited { "quota_paused" } else { "paused" });
        }
        {
            let _gate = self.gate.lock().await;
            sqlx::query("UPDATE downloads SET status='verifying' WHERE id=?")
                .bind(t.id)
                .execute(&self.db)
                .await?;
        }
        let expected: String = sqlx::query_scalar("SELECT expected_hash FROM downloads WHERE id=?")
            .bind(t.id)
            .fetch_one(&self.db)
            .await?;
        let part = t.part.clone();
        let dest = t.dest.clone();
        let replace_stamp = t.replace_stamp.clone();
        tokio::task::spawn_blocking(move || {
            file.sync_all()?;
            drop(file);
            crate::dashboard::verify(&part, &expected)?;
            disk::publish(&part, &dest, replace_stamp.as_deref())
        })
        .await??;
        Ok("completed")
    }
    async fn release_unused_lease(&self, chunk: i64) -> Result<()> {
        let _guard = self.gate.lock().await;
        sqlx::query("DELETE FROM leases WHERE chunk_id=?")
            .bind(chunk)
            .execute(&self.db)
            .await?;
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    async fn worker(
        &self,
        t: &Task,
        stop: &AtomicBool,
        done: &AtomicBool,
        slot: i64,
        writer: Writer,
        host: &str,
        edges: &[SocketAddr],
        pool: Arc<crate::host_limits::HostPool>,
        mut initial_work: Option<(tokio::sync::OwnedSemaphorePermit, Lease)>,
    ) -> Result<Step> {
        let mut tries = 0;
        let new_client = |generation: usize, list_override: Option<Vec<SocketAddr>>| {
            let mut list = list_override.unwrap_or_else(|| edges.to_vec());
            if !list.is_empty() && generation > 0 {
                let n = list.len();
                list.rotate_left((slot as usize + generation) % n);
            }
            self.client.with_edges(host, list, slot as usize)
        };
        let mut generation = 0;
        let mut client = if slot == 0 || edges.is_empty() {
            self.client.with_slot(slot as usize)
        } else {
            new_client(0, None)
        };
        let lane = &t.stats.slots[slot as usize];
        let mut recycles = 0;
        loop {
            if stop.load(Ordering::SeqCst) {
                if let Some((permit, lease)) = initial_work.take() {
                    drop(permit);
                    let _ = self.release_unused_lease(lease.chunk).await;
                }
                return Ok(Step::Paused);
            }
            let (permit, lease) = if let Some((permit, lease)) = initial_work.take() {
                (permit, lease)
            } else {
                if t.ranged
                    && pool.capacity > 1
                    && pool.active_jobs() > 1
                    && (slot as usize) >= pool.fair_share()
                {
                    if done.load(Ordering::Acquire) {
                        return Ok(Step::Done);
                    }
                    sleep(Duration::from_millis(50)).await;
                    continue;
                }
                let acquire = pool.semaphore.clone().acquire_owned();
                tokio::pin!(acquire);
                let permit = loop {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(Step::Paused);
                    }
                    if let Ok(permit) = timeout(Duration::from_millis(150), &mut acquire).await {
                        break permit?;
                    }
                };
                let lease = match self.claim(t, slot).await? {
                    Claim::Done => return Ok(Step::Done),
                    Claim::Limit => return Ok(Step::Limit),
                    Claim::Wait => {
                        drop(permit);
                        sleep(Duration::from_millis(40)).await;
                        continue;
                    }
                    Claim::Work(l) => l,
                };
                (permit, lease)
            };
            let mut uncommitted = 0;
            let outcome = self
                .fetch(
                    t,
                    &lease,
                    &client,
                    &writer,
                    slot as usize,
                    recycles < 3,
                    stop,
                    &pool,
                    &mut uncommitted,
                )
                .await;
            lane.reading.store(false, Ordering::Relaxed);
            lane.eligible.store(false, Ordering::Relaxed);
            {
                let _guard = self.gate.lock().await;
                let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
                if uncommitted > 0 {
                    // Failed storage or malformed body: charge received data without advancing the durable offset.
                    sqlx::query("INSERT INTO usage_ledger(period_id,download_id,checkpoint_key,bytes,recorded_ms) SELECT period_id,?,lower(hex(randomblob(16))),?,? FROM leases WHERE chunk_id=?")
                        .bind(t.id).bind(uncommitted).bind(super::now()).bind(lease.chunk).execute(&mut *tx).await?;
                }
                sqlx::query("DELETE FROM leases WHERE chunk_id=?")
                    .bind(lease.chunk)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
            match outcome {
                Ok(Step::Done) => {
                    tries = 0;
                    recycles = 0;
                }
                Ok(Step::Yield) => {
                    drop(permit);
                    tries = 0;
                    sleep(Duration::from_millis(60)).await;
                }
                Err(e) if e.is::<Recycle>() && recycles < 3 => {
                    recycles += 1;
                    generation += 1;
                    if edges.is_empty() {
                        let origin = self.client.target(&t.url);
                        let peers = self.client.edges(&origin).await;
                        client = new_client(generation, Some(peers));
                    } else {
                        client = new_client(generation, None);
                    }
                    t.stats.recycled.fetch_add(1, Ordering::Relaxed);
                }
                Ok(s) => return Ok(s),
                Err(e)
                    if (e.is::<Transient>()
                        || e.is::<std::io::Error>()
                        || e.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                            e.is_timeout() || e.is_connect() || e.is_request() || e.is_body()
                        }))
                        && tries < 4 =>
                {
                    t.stats.errors.fetch_add(1, Ordering::Relaxed);
                    if !t.ranged {
                        sqlx::query("UPDATE chunks SET next_byte=0 WHERE id=?")
                            .bind(lease.chunk)
                            .execute(&self.db)
                            .await?;
                        if t.length.is_none() {
                            tokio::fs::OpenOptions::new()
                                .write(true)
                                .open(&t.part)
                                .await?
                                .set_len(0)
                                .await?
                        }
                    }
                    let base_ms = 200u64 << tries;
                    let delay_ms = e
                        .downcast_ref::<Transient>()
                        .and_then(|t| t.delay)
                        .map_or(base_ms, |d| (d.as_millis() as u64).max(base_ms))
                        .saturating_add(retry_jitter_ms(slot, tries));
                    let mut remaining = delay_ms;
                    while remaining > 0 {
                        if stop.load(Ordering::SeqCst) {
                            return Ok(Step::Paused);
                        }
                        let step = remaining.min(50);
                        sleep(Duration::from_millis(step)).await;
                        remaining -= step;
                    }
                    tries += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }
    pub(crate) async fn pace(&self, n: usize, stop: &AtomicBool) {
        let rate = self.speed.load(Ordering::SeqCst);
        if rate == 0 {
            return;
        }
        // Reserve this quantum on the common rate timeline across all downloads.
        let now_us = self.pace_epoch.elapsed().as_micros() as u64;
        let cost_us = (n as u64 * 1_000_000).div_ceil(rate);
        let mut cursor = self.next_permit_us.load(Ordering::Relaxed);
        let deadline = loop {
            // Virtual token bucket: after inactivity allow at most 50 ms of credit.
            let floor=now_us.saturating_sub(50_000);
            let next = cursor.max(floor).saturating_add(cost_us);
            match self.next_permit_us.compare_exchange_weak(
                cursor,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break self.pace_epoch + Duration::from_micros(next),
                Err(current) => cursor = current,
            }
        };
        loop {
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero()
                || self.speed.load(Ordering::SeqCst) != rate
                || stop.load(Ordering::SeqCst)
            {
                break;
            }
            sleep(wait.min(Duration::from_millis(100))).await
        }
    }
    #[allow(clippy::too_many_arguments)]
    async fn fetch(
        &self,
        t: &Task,
        l: &Lease,
        client: &Transport,
        writer: &Writer,
        slot: usize,
        can_recycle: bool,
        stop: &AtomicBool,
        pool: &crate::host_limits::HostPool,
        uncommitted: &mut i64,
    ) -> Result<Step> {
        let send = http::request(
            client,
            Method::GET,
            &t.url,
            &t.session,
            t.ranged.then_some(if t.open_ended {
                http::ByteRange::From(l.start)
            } else {
                http::ByteRange::Span(l.start, l.stop)
            }),
            t.validator.as_deref(),
        );
        tokio::pin!(send);
        let response = loop {
            if stop.load(Ordering::SeqCst) {
                return Ok(Step::Paused);
            }
            if let Ok(r) = timeout(Duration::from_millis(200), &mut send).await {
                break r?;
            }
        };
        t.stats.connected(&response);
        let status = response.status().as_u16();
        ensure!(status != 403 || !crate::resolvers::is_filehost_url(&t.url), crate::resolvers::HOST_BLOCKED);
        let guard_html = t.package_part || crate::resolvers::binary_filename(&t.dest);
        ensure!(
            !guard_html
                || !crate::resolvers::is_html(
                    response
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                ),
            crate::resolvers::LANDING_PAGE
        );
        if status == 408 || status == 429 || status >= 500 {
            if matches!(status, 429 | 503) {
                t.stats.throttled.store(true, Ordering::Relaxed);
            }
            let delay = retry_after_delay(response.headers());
            return Err(Transient::with_delay(format!("Temporary HTTP {status}"), delay).into());
        }
        ensure!(
            response.status().is_success(),
            "HTTP {status}. Check access or refresh the expired link."
        );
        ensure!(
            response
                .headers()
                .get(CONTENT_ENCODING)
                .is_none_or(|v| v == "identity"),
            "Server encoded the representation; byte offsets cannot be verified"
        );
        let mut response_end = l.stop;
        let mut read_limit = u64::MAX;
        if t.ranged {
            ensure!(
                status == 206,
                "Server refused If-Range or ignored Range. Partial file preserved."
            );
            let (start, end, total) = http::served_range(&response)?;
            ensure!(
                start == l.start && Some(total) == t.length,
                "Unexpected Content-Range. Partial file preserved."
            );
            response_end = end.min(l.stop);
            if end > l.stop {
                read_limit = (l.stop - l.start) as u64;
            }
            if let Some(expected) = &t.validator {
                let key = if expected.starts_with('"') {
                    ETAG
                } else {
                    LAST_MODIFIED
                };
                if let Some(v) = response.headers().get(key) {
                    ensure!(
                        v.to_str().ok() == Some(expected),
                        "Resource validator changed"
                    )
                }
            }
        } else {
            ensure!(
                http::is_full_response(&response),
                "Unexpected HTTP response for sequential transfer"
            );
            if let (Some(len), Some(report)) = (t.length, response.content_length()) {
                ensure!(len as u64 == report, "Remote length changed")
            }
        }
        {
            let db = self.checkpoints.clone();
            let gate = self.gate.clone();
            let chunk = l.chunk;
            tokio::spawn(async move {
                let _gate = gate.lock().await;
                let _ = sqlx::query("UPDATE leases SET receiving=1 WHERE chunk_id=?")
                    .bind(chunk)
                    .execute(&db)
                    .await;
            });
        }
        let mut pos = l.start;
        const BLOCK: usize = 1024 * 1024;
        const HORIZON_STEP: i64 = 512 * 1024;
        let lane = &t.stats.slots[slot];
        let mut buffer = BytesMut::with_capacity(BLOCK.min((response_end - pos) as usize));
        let mut receipts = std::collections::VecDeque::new();
        let mut paced = 0usize;
        lane.last.store(t.stats.ms(), Ordering::Relaxed);
        lane.recycle.store(false, Ordering::Relaxed);
        lane.reading.store(true, Ordering::Relaxed);
        let stream = response
            .bytes_stream()
            .map_err(|e| std::io::Error::other(e.without_url()));
        let mut body = tokio_util::io::StreamReader::new(stream).take(read_limit);
        let mut last = Instant::now();
        let mut last_data = Instant::now();
        let mut horizon = l.start;
        let mut prepared_tail = false;
        let mut sniff = guard_html && l.start == 0;
        let mut heartbeat = Box::pin(sleep(Duration::from_millis(200)));
        let outcome: Result<Step> = async {
            let step = loop {
                lane.eligible.store(
                    can_recycle
                        && t.ranged
                        && response_end - pos - buffer.len() as i64 > 1024 * 1024,
                    Ordering::Relaxed,
                );
                if lane.recycle.swap(false, Ordering::Relaxed)
                    && lane.eligible.load(Ordering::Relaxed)
                    && self.speed.load(Ordering::Relaxed) == 0
                {
                    break Err(Recycle.into());
                }
                if last_data.elapsed() >= Duration::from_secs(20) {
                    break Err(Transient::new("Socket read timed out").into());
                }
                if stop.load(Ordering::SeqCst) {
                    break Ok(Step::Paused);
                }
                if t.ranged
                    && pool.capacity > 1
                    && pool.active_jobs() > 1
                    && slot >= pool.fair_share()
                {
                    break Ok(Step::Yield);
                }
                let current = pos + buffer.len() as i64;
                if t.ranged
                    && !prepared_tail
                    && lane.end.load(Ordering::Relaxed) - current <= 1024 * 1024
                {
                    prepared_tail = true;
                    lane.tail_ready.store(true, Ordering::Relaxed);
                }
                let mut read_size = BLOCK - buffer.len();
                if t.ranged && current < response_end {
                    if current >= horizon {
                        let proposed = current.saturating_add(HORIZON_STEP).min(response_end);
                        lane.protected.fetch_max(proposed, Ordering::SeqCst);
                        horizon = proposed.min(lane.limit.load(Ordering::SeqCst));
                    }
                    if horizon <= current {
                        break Ok(Step::Done);
                    }
                    read_size = read_size.min((horizon - current) as usize);
                }
                let read_res: Option<std::io::Result<usize>> = {
                    use futures_util::future::{select, Either};
                    let mut chunk_reader = (&mut body).take(read_size as u64);
                    let reading = chunk_reader.read_buf(&mut buffer);
                    tokio::pin!(reading);
                    match select(reading, heartbeat.as_mut()).await {
                        Either::Left((r, _)) => Some(r),
                        Either::Right((_, _)) => {
                            heartbeat.as_mut().reset(Instant::now() + Duration::from_millis(200));
                            None
                        }
                    }
                };
                match read_res {
                    Some(Ok(0)) => {
                        if t.length.is_some() && pos + buffer.len() as i64 != response_end {
                            break Err(Transient::new(
                                "Connection closed before requested bytes arrived",
                            )
                            .into());
                        }
                        break Ok(Step::Done);
                    }
                    Some(Ok(n)) => {
                        *uncommitted += n as i64;
                        last_data = Instant::now();
                        self.received.fetch_add(n as u64, Ordering::Relaxed);
                        lane.bytes.fetch_add(n as u64, Ordering::Relaxed);
                        lane.last.store(t.stats.ms(), Ordering::Relaxed);
                        if sniff {
                            ensure!(!crate::resolvers::html_prefix(&buffer), crate::resolvers::LANDING_PAGE);
                            sniff = buffer.len() < 512;
                        }
                        if n as i64 > response_end - current {
                            break Err(anyhow!("Response exceeded authorized byte interval"));
                        }
                        if self.speed.load(Ordering::Relaxed) > 0 {
                            paced += n;
                            if paced >= 128 * 1024 {
                                self.pace(paced, stop).await;
                                paced = 0;
                                last_data = Instant::now();
                            }
                        }
                    }
                    Some(Err(e)) => break Err(Transient::new(e.to_string()).into()),
                    None => {}
                }
                let timed = last.elapsed() >= Duration::from_secs(1);
                if !sniff && !buffer.is_empty() && (buffer.len() >= BLOCK || timed) {
                    let n = buffer.len() as i64;
                    lane.eligible.store(false, Ordering::Relaxed);
                    receipts.push_back(
                        writer
                            .push(
                                l.chunk,
                                pos,
                                buffer.split().freeze(),
                                timed || pos + n == response_end,
                            )
                            .await?,
                    );
                    while let Some(receipt) = receipts.front_mut() {
                        use tokio::sync::oneshot::error::TryRecvError;
                        match receipt.try_recv() {
                            Ok(Ok(written)) => *uncommitted -= written,
                            Ok(Err(reason)) => return Err(anyhow!(reason)),
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Closed) => return Err(anyhow!("Disk writer exited")),
                        }
                        receipts.pop_front();
                    }
                    pos += n;
                    buffer = BytesMut::with_capacity(BLOCK.min((response_end - pos) as usize));
                    last = Instant::now();
                    last_data = Instant::now();
                }
            };
            if paced > 0 {
                self.pace(paced, stop).await;
            }
            if !buffer.is_empty() && (!sniff || matches!(step, Ok(Step::Done))) {
                ensure!(!sniff || !crate::resolvers::html_prefix(&buffer), crate::resolvers::LANDING_PAGE);
                let n = buffer.len() as i64;
                receipts.push_back(writer.push(l.chunk, pos, buffer.freeze(), true).await?);
                pos += n;
            }
            step
        }
        .await;
        lane.reading.store(false, Ordering::Relaxed);
        let mut write_error = None;
        for receipt in receipts {
            match receipt.await {
                Ok(Ok(n)) => *uncommitted -= n,
                Ok(Err(e)) => write_error = Some(e),
                Err(_) => {
                    write_error = Some("Disk writer exited before confirming the checkpoint".into())
                }
            }
        }
        if let Some(e) = write_error {
            return Err(anyhow!(e));
        }
        if t.length.is_none() && matches!(outcome, Ok(Step::Done)) {
            let _g = self.gate.lock().await;
            let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
            if pos == 0 {
                sqlx::query("DELETE FROM chunks WHERE id=?")
                    .bind(l.chunk)
                    .execute(&mut *tx)
                    .await?;
            } else {
                sqlx::query("UPDATE chunks SET end_byte=? WHERE id=?")
                    .bind(pos)
                    .bind(l.chunk)
                    .execute(&mut *tx)
                    .await?;
            }
            sqlx::query("UPDATE downloads SET total_bytes=? WHERE id=?")
                .bind(pos)
                .bind(t.id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
        outcome
    }
}
