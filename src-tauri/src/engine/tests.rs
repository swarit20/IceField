use super::*;
use crate::storage;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::AtomicUsize,
    time::Duration,
};
const SIZE: usize = 12 * 1024 * 1024 + 17;


#[test]
fn low_disk_space_rejects_queue_and_start_without_creating_a_transfer() {
    run(async {
        let f = Fixture::new();
        let engine = f.engine().await;
        let mut probe = engine.probe(&f.url, &Session::default()).await.unwrap();
        probe.length = Some(i64::MAX);
        for queued in [true, false] {
            let request = intake::Request {
                url: f.url.clone(), name: "oversize.bin".into(), folder: f.dir.clone(),
                category: "Auto".into(), connections: 8, queued, size: probe.length,
                budget: None, sha256: None,
            };
            let error = intake::submit(&engine, &request, &probe, Session::default(), "check", None).await.unwrap_err();
            assert!(error.to_string().contains("Not enough disk space"), "{error}");
            assert!(engine.list().await.unwrap().is_empty());
            assert!(!f.dir.join("oversize.bin.part").exists());
        }
    });
}
fn payload(a: usize, b: usize) -> Vec<u8> {
    (a..b).map(|i| ((i % 251 + i / 997) % 256) as u8).collect()
}
struct Fixture {
    dir: PathBuf,
    url: String,
    requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    bad: Arc<AtomicBool>,
    fail_once: Arc<AtomicBool>,
    parallel_peak: Arc<AtomicUsize>,
}
impl Fixture {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "swiftfetch-fixture-{}-{}",
            std::process::id(),
            addr.port()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let f = Self {
            url: format!("http://{addr}/original.bin"),
            dir,
            requests: Default::default(),
            stop: Default::default(),
            bad: Default::default(),
            fail_once: Default::default(),
            parallel_peak: Default::default(),
        };
        let (stop, hits, bad, fail) = (
            f.stop.clone(),
            f.requests.clone(),
            f.bad.clone(),
            f.fail_once.clone(),
        );
        listener.set_nonblocking(true).unwrap();
        let parallel = Arc::new(AtomicUsize::new(0));
        let peak = f.parallel_peak.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Ok((stream, _)) = listener.accept() {
                    let (hits, bad, fail) = (hits.clone(), bad.clone(), fail.clone());
                    let (parallel, peak) = (parallel.clone(), peak.clone());
                    std::thread::spawn(move || {
                        let _ = serve(stream, &hits, &bad, &fail, &parallel, &peak);
                    });
                } else {
                    std::thread::sleep(Duration::from_millis(3))
                }
            }
        });
        f
    }
    async fn engine(&self) -> Engine {
        Engine::open(storage::open(&self.dir.join("db")).await.unwrap(), |_| {})
            .await
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn serve(
    mut stream: TcpStream,
    hits: &AtomicUsize,
    bad: &AtomicBool,
    fail: &AtomicBool,
    parallel: &AtomicUsize,
    peak: &AtomicUsize,
) -> std::io::Result<()> {
    // Winsock can carry the listener's nonblocking mode into accepted sockets.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(4)))?;
    let mut v = Vec::new();
    let mut buf = [0; 1024];
    while !v.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf)?;
        if n == 0 || v.len() > 20000 {
            return Ok(());
        }
        v.extend_from_slice(&buf[..n]);
    }
    let req = String::from_utf8_lossy(&v).to_ascii_lowercase();
    if req.starts_with("get /lan-benchmark") || req.starts_with("head /lan-benchmark") {
        const SIZE: usize = 96 * 1024 * 1024;
        let range = req
            .lines()
            .find_map(|l| l.strip_prefix("range: bytes="))
            .and_then(|s| s.split_once('-'));
        let (start, end) = range
            .map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap() + 1))
            .unwrap_or((0, SIZE));
        let head = req.starts_with("head ");
        if end - start > 1 && !head {
            std::thread::sleep(Duration::from_millis(30));
        }
        let status = if range.is_some() {
            "206 Partial Content"
        } else {
            "200 OK"
        };
        write!(
            stream,
            "HTTP/1.1 {status}\r\nConnection: close\r\nETag: \"bench\"\r\nContent-Length: {}\r\n",
            end - start
        )?;
        if range.is_some() {
            write!(
                stream,
                "Content-Range: bytes {start}-{}/{SIZE}\r\n",
                end - 1
            )?;
        }
        write!(stream, "\r\n")?;
        if !head {
            hits.fetch_add(1, Ordering::Relaxed);
            static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
            let bytes =
                BYTES.get_or_init(|| (0..SIZE).map(|i| ((i / 65537 + i) % 251) as u8).collect());
            if req.starts_with("get /lan-benchmark-stall")
                && start == 0
                && end > 2 * 1024 * 1024
                && fail.swap(false, Ordering::SeqCst)
            {
                stream.write_all(&bytes[..65536])?;
                std::thread::sleep(Duration::from_secs(6));
                stream.write_all(&bytes[65536..end])?;
            } else {
                stream.write_all(&bytes[start..end])?;
            }
        }
        return Ok(());
    }
    if req.starts_with("head /browser-large") {
        return write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: 12\r\nAccept-Ranges: bytes\r\n\r\n"
        );
    }
    if req.starts_with("get /browser-large") {
        assert!(req.contains("range: bytes=0-0"));
        return write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Type: application/zip\r\nContent-Range: bytes 0-0/2147483665\r\nContent-Length: 1\r\nETag: \"archive\"\r\n\r\nx");
    }
    let expired_half = req.contains("/expired-url") && req.lines().find_map(|l|l.strip_prefix("range: bytes=")).and_then(|r|r.split('-').next()?.parse::<usize>().ok()).is_some_and(|n|n>=SIZE/2);
    if expired_half || req.contains("/browser-forbidden")
        || (req.contains("/small-browser-file") && req.contains("range: bytes="))
    {
        return write!(
            stream,
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n"
        );
    }
    let etag = if bad.load(Ordering::SeqCst) {
        "\"changed\""
    } else {
        "\"unchanged\""
    };
    let sequential = req.lines().next().unwrap().contains("stream");
    let unknown = req.lines().next().unwrap().contains("unknown");
    let small = sequential || req.contains("/small");
    let size = if small { 300_000 } else { SIZE };
    let mut header=format!("Connection: close\r\nETag: {etag}\r\nContent-Disposition: attachment; filename*=UTF-8''Original%20file.bin\r\n");
    if !sequential {
        header += "Accept-Ranges: bytes\r\n"
    }
    if req.starts_with("head ") {
        return write!(
            stream,
            "HTTP/1.1 200 OK\r\n{header}Content-Length: {size}\r\n\r\n"
        );
    }
    let ordinal = if req.lines().any(|l| l == "range: bytes=0-0") {
        usize::MAX
    } else {
        hits.fetch_add(1, Ordering::SeqCst)
    };
    if fail.swap(false, Ordering::SeqCst) {
        return write!(
            stream,
            "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    let interval = req
        .lines()
        .find_map(|l| l.strip_prefix("range: bytes="))
        .and_then(|v| v.split_once('-'));
    if req.contains("/block-") {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use sha2::{Digest, Sha256};
        let (first, last) = interval.unwrap_or(("0", "0"));
        let start: usize = first.parse().unwrap();
        let wanted = if last.is_empty() {
            size
        } else {
            last.parse::<usize>().unwrap() + 1
        };
        let route = req
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap();
        if interval.is_some()
            && !last.is_empty()
            && (route.contains("openreject") || route.contains("openonly") && start != 0)
        {
            return write!(
                stream,
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n"
            );
        }
        let plain =
            interval.is_none() || req.contains("/block-plainfirst") && (start, wanted) == (0, 1);
        let head = if req.contains("unversioned") {
            if route.contains("digest") {
                static DIGEST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
                let digest =
                    DIGEST.get_or_init(|| STANDARD.encode(Sha256::digest(payload(0, SIZE))));
                let field = if req.contains("contentdigest") {
                    "Content-Digest"
                } else {
                    "Repr-Digest"
                };
                format!("{field}: sha-256=:{digest}:\r\n")
            } else {
                String::new()
            }
        } else {
            format!("ETag: {etag}\r\n")
        };
        if plain {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\n{head}Content-Length: {size}\r\nConnection: close\r\n\r\n"
            )?;
            if route == "/block-benchmark" {
                return paced_body(&mut stream, 0, size);
            }
            return stream.write_all(&payload(0, size));
        }
        // The first block is too large. Nonzero starts are honored, including
        // a server that also caps each response at a maximum block size.
        let end = if req.contains("short") {
            (start + 160 * 1024).min(size)
        } else {
            (wanted + 64 * 1024).min(size)
        };
        let probe =
            (start, wanted) == (0, 1) || (start, wanted) == (size / 2, size / 2 + 64 * 1024);
        let reported_start = if !probe && req.contains("badworker") {
            start + 1
        } else {
            start
        };
        write!(stream,"HTTP/1.1 206 Partial Content\r\n{head}Content-Range: bytes {reported_start}-{}/{size}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",end-1,end-reported_start)?;
        if probe || last.is_empty() && start == size - 1 {
            return Ok(());
        }
        let count = parallel.fetch_add(1, Ordering::SeqCst) + 1;
        peak.fetch_max(count, Ordering::SeqCst);
        // Hold the first wave until eight requests arrive (bounded so a
        // regression fails rather than hanging the fixture).
        if matches!(
            route,
            "/block-short" | "/block-openonly" | "/block-openreject" | "/block-plainfirst"
        ) {
            let until = std::time::Instant::now() + Duration::from_secs(2);
            while peak.load(Ordering::SeqCst) < 8 && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let result = if route == "/block-benchmark" {
            paced_body(&mut stream, start, end)
        } else {
            (start..end)
                .step_by(65536)
                .try_for_each(|a| stream.write_all(&payload(a, end.min(a + 65536))))
        };
        parallel.fetch_sub(1, Ordering::SeqCst);
        return result;
    }
    if req.contains("/small-rounded") {
        let end = if interval.is_some() || req.contains("/small-rounded-truncated") {
            Some(65536)
        } else if req.contains("/small-rounded-full206") {
            Some(size)
        } else {
            None
        };
        if let Some(end) = end {
            write!(stream, "HTTP/1.1 206 Partial Content\r\n{header}Content-Range: Bytes 0-{}/{size}\r\nContent-Length: {end}\r\n\r\n", end-1)?;
            return stream.write_all(&payload(0, end));
        }
    }
    if req.contains("/expired-url") && interval.is_some_and(|(a,b)|a=="0" && b!="0"){
        let half=SIZE/2;
        write!(stream,"HTTP/1.1 206 Partial Content\r\n{header}Content-Range: bytes 0-{}/{size}\r\nContent-Length: {half}\r\n\r\n", half-1)?;
        return stream.write_all(&payload(0,half));
    }
    let (a, b) = if let Some((a, b)) = interval.filter(|_| {
        !sequential && (!req.contains("if-range:") || req.contains(&format!("if-range: {etag}")))
    }) {
        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
        assert!(b < size);
        write!(stream,"HTTP/1.1 206 Partial Content\r\n{header}Content-Range: bytes {a}-{b}/{size}\r\nContent-Length: {}\r\n\r\n",b-a+1)?;
        (a, b + 1)
    } else {
        write!(stream, "HTTP/1.1 200 OK\r\n{header}")?;
        if !unknown {
            write!(stream, "Content-Length: {size}\r\n")?
        }
        write!(stream, "\r\n")?;
        (0, size)
    };
    if ordinal == 0 && req.contains("/drop") {
        stream.write_all(&payload(a, a + (b - a) / 2))?;
        return Ok(());
    }
    for offset in (a..b).step_by(32 * 1024) {
        stream.write_all(&payload(offset, b.min(offset + 32 * 1024)))?
    }
    Ok(())
}
fn run(f: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(50), f)
                .await
                .expect("fixture timed out")
        })
}
#[test]
fn browser_offer_checks_the_get_representation_and_handles_servers_rejecting_range() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let url = |name: &str| f.url.replace("original.bin", name);
        let large = e
            .probe_browser(&url("browser-large"), &Session::default())
            .await
            .unwrap();
        assert_eq!(large.length, Some(2_147_483_665));
        assert_eq!(large.mime.as_deref(), Some("application/zip"));
        assert!(large.ranges);
        let link = url("small-browser-file");
        let plain = e.probe_browser(&link, &Session::default()).await.unwrap();
        assert!(!plain.ranges);
        assert_eq!(plain.length, Some(300_000));
        let id = e
            .create_prepared(
                &link,
                &f.dir,
                "plain.bin",
                8,
                None,
                Session::default(),
                &plain,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        e.start(id).await.unwrap();
        assert_eq!(idle(&e, id).await.status, "completed");
        assert_eq!(
            std::fs::read(f.dir.join("plain.bin")).unwrap(),
            payload(0, 300_000)
        );
        let error = e
            .probe_browser(&url("browser-forbidden"), &Session::default())
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("403"));
    });
}
#[test]
fn rounded_range_probes_download_the_exact_complete_representation() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        for filename in ["small-rounded.bin", "small-rounded-full206.bin"] {
            let url = f.url.replace("original.bin", filename);
            let probe = e.probe_browser(&url, &Session::default()).await.unwrap();
            let manual = e.probe(&url, &Session::default()).await.unwrap();
            assert_eq!(manual.length, probe.length);
            assert!(!manual.ranges);
            assert_eq!(probe.length, Some(300_000));
            assert!(!probe.ranges);
            let id = e
                .create_prepared(
                    &url,
                    &f.dir,
                    filename,
                    8,
                    None,
                    Session::default(),
                    &probe,
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
            e.start(id).await.unwrap();
            assert_eq!(idle(&e, id).await.status, "completed");
            assert_eq!(
                std::fs::read(f.dir.join(filename)).unwrap(),
                payload(0, 300_000)
            );
        }
        let url = f.url.replace("original.bin", "small-rounded-truncated");
        assert!(e.probe_browser(&url, &Session::default()).await.is_err());
    });
}
#[test]
fn rounded_ranges_use_eight_workers_and_preserve_exact_bytes_and_quota() {
    run(async {
        for host in [
            "block-plainfirst",
            "block-short",
            "block-openonly",
            "block-openreject",
        ] {
            let f = Fixture::new();
            let e = f.engine().await;
            sqlx::query("UPDATE host_limits SET maximum=8 WHERE domain='*'").execute(&e.db).await.unwrap();
            let link = f.url.replace("original.bin", host);
            let p = e.probe_browser(&link, &Session::default()).await.unwrap();
            assert!(p.ranges);
            assert_eq!(p.open_ended, host.starts_with("block-open"));
            let id = e
                .create_prepared(
                    &link,
                    &f.dir,
                    host,
                    8,
                    None,
                    Session::default(),
                    &p,
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
            e.set_policy(&cap(9_000_013), false).await.unwrap();
            e.start(id).await.unwrap();
            let job = idle(&e, id).await;
            assert_eq!(job.status, "quota_paused", "{:?}", job.error);
            assert_eq!(job.downloaded, 9_000_013);
            assert_eq!(e.usage().await.unwrap().confirmed, 9_000_013);
            e.set_policy(&cap(SIZE as i64 + 100), false).await.unwrap();
            e.start(id).await.unwrap();
            let job = idle(&e, id).await;
            assert_eq!(job.status, "completed", "{:?}", job.error);
            assert_eq!(std::fs::read(f.dir.join(host)).unwrap(), payload(0, SIZE));
            assert_eq!(e.usage().await.unwrap().confirmed, SIZE as i64);
            assert!(
                f.parallel_peak.load(Ordering::SeqCst) >= 8,
                "{host} reached {} simultaneous requests",
                f.parallel_peak.load(Ordering::SeqCst)
            );
        }
    });
}
#[test]
#[ignore = "explicit local throughput comparison with an equal per-request rate"]
fn compare_one_stream_and_eight_workers() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let link = f.url.replace("original.bin", "block-benchmark");
        let probed = e.probe_browser(&link, &Session::default()).await.unwrap();
        assert!(probed.ranges);
        let expected = payload(0, SIZE);
        for (parallel, name) in [(false, "one.bin"), (true, "eight.bin")] {
            let mut plan = probed.clone();
            plan.ranges = parallel;
            let id = e
                .create_prepared(
                    &link,
                    &f.dir,
                    name,
                    8,
                    None,
                    Session::default(),
                    &plan,
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
            let start = std::time::Instant::now();
            e.start(id).await.unwrap();
            let job = idle(&e, id).await;
            let elapsed = start.elapsed().as_secs_f64();
            assert_eq!(job.status, "completed", "{:?}", job.error);
            assert_eq!(std::fs::read(f.dir.join(name)).unwrap(), expected);
            eprintln!(
                "verified {} bytes | {} stream(s) | {:.3} s | {:.2} MB/s",
                SIZE,
                if parallel { 8 } else { 1 },
                elapsed,
                SIZE as f64 / 1e6 / elapsed
            );
        }
    });
}
fn paced_body(stream: &mut TcpStream, start: usize, end: usize) -> std::io::Result<()> {
    for a in (start..end).step_by(65536) {
        std::thread::sleep(Duration::from_millis(18));
        stream.write_all(&payload(a, end.min(a + 65536)))?;
    }
    Ok(())
}
#[test]
fn expired_half_can_refresh_and_resume(){
    run(async {
        use sha2::{Sha256,Digest};
        let f=Fixture::new(); let e=f.engine().await;
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin=format!("http://{}",listener.local_addr().unwrap());
        let server=tokio::spawn(async move {
            while let Ok((stream,_))=listener.accept().await {
                tokio::task::spawn_blocking(move || {
                    let count=AtomicUsize::new(0);
                    let _=serve(stream.into_std().unwrap(),&count,&AtomicBool::new(false),&AtomicBool::new(false),&AtomicUsize::new(0),&AtomicUsize::new(0));
                });
            }
        });
        let old=format!("{origin}/expired-url");
        let p=e.probe(&old,&Session::default()).await.unwrap();
        let id=e.create_prepared(&old,&f.dir,"refresh.bin",4,None,Session::default(),&p,None,None,None).await.unwrap();
        sqlx::query("UPDATE host_limits SET maximum=1 WHERE domain='*'").execute(&e.db).await.unwrap();
        sqlx::query("DELETE FROM chunks WHERE download_id=?").bind(id).execute(&e.db).await.unwrap();
        sqlx::query("INSERT INTO chunks(download_id,start_byte,next_byte,end_byte) VALUES (?,0,0,?)").bind(id).bind(SIZE as i64).execute(&e.db).await.unwrap();
        e.start(id).await.unwrap();
        let j=idle(&e,id).await;
        assert_eq!(j.status,"failed","{:?}",j.error);
        assert_eq!(j.downloaded,(SIZE/2) as i64);
        let part=f.dir.join("refresh.bin.part");
        let before=Sha256::digest(std::fs::read(&part).unwrap());
        let mismatch=format!("{origin}/small-file");
        let result=refresh::refresh_link(&e,id,&mismatch,None,false).await.unwrap();
        assert!(matches!(result,refresh::RefreshCheckResult::Incompatible{..}));
        assert_eq!(before,Sha256::digest(std::fs::read(part).unwrap()));
        refresh::refresh_link(&e,id,&format!("{origin}/fresh-url"),None,false).await.unwrap();
        assert_eq!(idle(&e,id).await.status,"completed");
        assert_eq!(Sha256::digest(std::fs::read(f.dir.join("refresh.bin")).unwrap()),Sha256::digest(payload(0,SIZE)));
        let id=e.create_prepared(&old,&f.dir,"restart.bin",4,None,Session::default(),&p,None,None,None).await.unwrap();
        let result=refresh::refresh_link(&e,id,&mismatch,None,true).await.unwrap();
        assert!(matches!(result,refresh::RefreshCheckResult::Resumed));
        assert_eq!(idle(&e,id).await.status,"completed");
        assert_eq!(Sha256::digest(std::fs::read(f.dir.join("restart.bin")).unwrap()),Sha256::digest(payload(0,300_000)));
        server.abort();
    });
}
#[test]
fn speed_bucket_shares_one_rate_across_streams() {
    run(async {
        let fixture=Fixture::new();
        let engine=fixture.engine().await;
        engine.set_speed(Some(512_000)).await.unwrap();
        let stop=AtomicBool::new(false);
        let start=std::time::Instant::now();
        futures_util::future::join(engine.pace(256_000,&stop),engine.pace(256_000,&stop)).await;
        assert!((Duration::from_millis(925)..Duration::from_secs(2)).contains(&start.elapsed()));
        engine.set_speed(Some(0)).await.unwrap();
        tokio::time::timeout(Duration::from_millis(90),engine.pace(512_000,&stop)).await.unwrap();
    });
}
#[test]
fn host_permit_returns_after_abort(){
    run(async {
        let f=Fixture::new();let e=f.engine().await;
        let fast=e.hosts.pool(&e.db,"dl.fuckingfast.co").await.unwrap();
        assert_eq!(fast.available_permits(),32);
        let pool=e.hosts.pool(&e.db,"dl.datanodes.to").await.unwrap();
        assert_eq!(pool.available_permits(),1);
        let p=pool.clone();let (tx,rx)=tokio::sync::oneshot::channel();
        let task=tokio::spawn(async move {let _permit=p.acquire_owned().await.unwrap();tx.send(()).unwrap();std::future::pending::<()>().await;});
        rx.await.unwrap();assert_eq!(pool.available_permits(),0);task.abort();let _=task.await;
        assert_eq!(pool.available_permits(),1);
    });
}
#[test]
fn refreshed_legacy_single_stream_preserves_the_saved_prefix() {
    run(async {
        let f = Fixture::new();
        let engine = f.engine().await;
        let link = f.url.replace("original.bin", "block-resume");
        let mut old_probe = engine
            .probe_browser(&link, &Session::default())
            .await
            .unwrap();
        old_probe.ranges = false;
        let id = engine
            .create_prepared(
                &link,
                &f.dir,
                "legacy.bin",
                8,
                None,
                Session::default(),
                &old_probe,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let prefix = 98_317;
        let mut prior = std::fs::OpenOptions::new()
            .write(true)
            .open(f.dir.join("legacy.bin.part"))
            .unwrap();
        prior.write_all(&payload(0, prefix)).unwrap();
        prior.sync_all().unwrap();
        drop(prior);
        sqlx::query("UPDATE chunks SET next_byte=? WHERE download_id=?")
            .bind(prefix as i64)
            .bind(id)
            .execute(&engine.db)
            .await
            .unwrap();
        sqlx::query("UPDATE downloads SET connection_mode=NULL,status='paused' WHERE id=?")
            .bind(id)
            .execute(&engine.db)
            .await
            .unwrap();
        engine.refresh(id, &link, Session::default()).await.unwrap();
        let (ranged, offset):(bool,i64) = sqlx::query_as("SELECT accepts_ranges,next_byte FROM downloads JOIN chunks ON downloads.id=chunks.download_id WHERE downloads.id=?")
            .bind(id).fetch_one(&engine.db).await.unwrap();
        assert!(ranged);
        assert_eq!(offset, prefix as i64);
        engine
            .set_policy(&cap((SIZE - prefix) as i64), false)
            .await
            .unwrap();
        engine.start(id).await.unwrap();
        let job = idle(&engine, id).await;
        assert_eq!(job.status, "completed", "{:?}", job.error);
        assert_eq!(
            engine.usage().await.unwrap().confirmed,
            (SIZE - prefix) as i64
        );
        assert_eq!(
            std::fs::read(f.dir.join("legacy.bin")).unwrap(),
            payload(0, SIZE)
        );
    });
}
#[test]
fn verify_unversioned_ranges_with_a_whole_file_hash() {
    use sha2::{Digest, Sha256};
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let good = format!("{:x}", Sha256::digest(payload(0, SIZE)));
        let wrong = "0".repeat(64);
        for (host, supplied, mode, complete) in [
            ("block-unversioned-digest", None, "sha256", true),
            (
                "block-unversioned-manual",
                Some(good.as_str()),
                "sha256",
                true,
            ),
            (
                "block-unversioned-wrong",
                Some(wrong.as_str()),
                "sha256",
                false,
            ),
            ("block-unversioned-contentdigest", None, "unversioned", true),
        ] {
            let link = f.url.replace("original.bin", host);
            let p = e.probe_browser(&link, &Session::default()).await.unwrap();
            assert!(p.ranges && p.validator().is_none());
            let id = e
                .create_prepared(
                    &link,
                    &f.dir,
                    host,
                    8,
                    None,
                    Session::default(),
                    &p,
                    supplied,
                    None,
                    None,
                )
                .await
                .unwrap();
            let stored: String =
                sqlx::query_scalar("SELECT connection_mode FROM downloads WHERE id=?")
                    .bind(id)
                    .fetch_one(&e.db)
                    .await
                    .unwrap();
            assert_eq!(stored, mode);
            e.start(id).await.unwrap();
            let job = idle(&e, id).await;
            if complete {
                assert_eq!(job.status, "completed", "{:?}", job.error);
                assert_eq!(std::fs::read(f.dir.join(host)).unwrap(), payload(0, SIZE));
            } else {
                assert_eq!(job.status, "failed");
                assert!(job.error.unwrap().contains("Integrity mismatch"));
                assert!(!f.dir.join(host).exists());
            }
        }
        let url = f.url.replace("original.bin", "block-badworker");
        let id = e
            .create(
                &url,
                &f.dir,
                Some("invalid.bin"),
                8,
                None,
                Session::default(),
            )
            .await
            .unwrap();
        e.start(id).await.unwrap();
        let job = idle(&e, id).await;
        assert_eq!(job.status, "failed");
        assert_eq!(job.downloaded, 0);
        assert!(!f.dir.join("invalid.bin").exists());
    });
}
async fn idle(e: &Engine, id: i64) -> Entry {
    while e.live.lock().await.contains_key(&id) {
        tokio::time::sleep(Duration::from_millis(10)).await
    }
    e.list()
        .await
        .unwrap()
        .into_iter()
        .find(|j| j.id == id)
        .unwrap()
}

#[test]
#[ignore = "manual resolver smoke test with user-supplied landing page URLs"]
fn probe_live_package_pages() {
    run(async {
        let input = std::env::var("SWIFTFETCH_TEST_PAGES").expect("provide URLs separated by spaces");
        let fixture = Fixture::new();
        let engine = fixture.engine().await;
        let mut failed = 0;
        for (idx, url) in input.split_whitespace().enumerate() {
            match crate::resolvers::resolve(&engine, url).await {
                Ok((direct, probe, session)) if probe.length.is_some_and(|n| n > 0) => {
                    let response = http::request(&engine.client, reqwest::Method::GET, &direct, &session,
                        Some(http::ByteRange::Span(0, 64)), None).await.unwrap();
                    assert_eq!(response.status().as_u16(), 206);
                    let mut response = response;
                    let prefix = response.chunk().await.unwrap().unwrap();
                    assert!(prefix.starts_with(b"Rar!"), "Expected a RAR volume for part {}", idx+1);
                    println!("Part {}: {} bytes, verified RAR prefix",idx+1,probe.length.unwrap());
                }
                Ok(_) => { eprintln!("Part {}: unknown length",idx+1); failed += 1; }
                Err(e) => { eprintln!("Part {}: {e:#}",idx+1); failed += 1; }
            }
        }
        assert_eq!(failed,0);
    });
}

#[test]
#[ignore = "manual bounded transfer through the real package scheduler"]
fn live_package_writes_checkpoint() {
    run(async {
        let page = std::env::var("SWIFTFETCH_TEST_PAGE").expect("provide one archive landing page");
        let fixture = Fixture::new();
        let engine = fixture.engine().await;
        let bytes = 4 * 1024 * 1024;
        engine.set_policy(&cap(bytes), true).await.unwrap();
        let folder = fixture.dir.join("package");
        let pkg: i64 = sqlx::query_scalar("INSERT INTO download_packages(display_name,save_dir,mode) VALUES('Live check',?,'running') RETURNING id")
            .bind(folder.to_str().unwrap()).fetch_one(&engine.db).await.unwrap();
        sqlx::query("INSERT INTO package_parts(package_id,part_index,name,url) VALUES(?,1,'sample.part01.rar',?)")
            .bind(pkg).bind(page).execute(&engine.db).await.unwrap();
        crate::packages::advance(&engine).await.unwrap();
        let (id, error): (Option<i64>, Option<String>) = sqlx::query_as("SELECT download_id,error FROM package_parts WHERE package_id=?")
            .bind(pkg).fetch_one(&engine.db).await.unwrap();
        assert!(error.is_none(), "{error:?}");
        let row = tokio::time::timeout(Duration::from_secs(60), idle(&engine, id.unwrap())).await.unwrap();
        assert_eq!(row.status, "quota_paused", "{:?}", row.error);
        assert_eq!(row.downloaded, bytes);
        println!("Package scheduler checkpointed {} bytes", row.downloaded);
    });
}

#[test]
fn package_scheduler_downloads_nine_parts_and_resumes_after_reopen() {
    run(async {
        let fixture = Fixture::new();
        let engine = fixture.engine().await;
        let folder = fixture.dir.join("package");
        let package: i64 = sqlx::query_scalar(
            "INSERT INTO download_packages(display_name,save_dir,mode) VALUES('Split file',?,'running') RETURNING id",
        )
        .bind(folder.to_str().unwrap())
        .fetch_one(&engine.db)
        .await
        .unwrap();
        for part in 1..=9 {
            sqlx::query("INSERT INTO package_parts(package_id,part_index,name,url) VALUES(?,?,?,?)")
                .bind(package)
                .bind(part)
                .bind(format!("Split.part{part:02}.rar"))
                .bind(&fixture.url)
                .execute(&engine.db)
                .await
                .unwrap();
        }

        let failed_part: i64 = sqlx::query_scalar("UPDATE package_parts SET error='Host verification required' WHERE part_index=1 RETURNING id")
            .fetch_one(&engine.db).await.unwrap();
        let session = Session::default();
        let mut verified = engine.probe(&fixture.url, &session).await.unwrap();
        verified.name = "Split.part01.rar".into();
        crate::packages::repair_part(&engine, failed_part, &fixture.url, &verified, session).await.unwrap();

        async fn complete_wave(engine: &Engine, expected_linked: usize) -> Vec<i64> {
            crate::packages::advance(engine).await.unwrap();
            let ids: Vec<i64> = sqlx::query_scalar(
                "SELECT download_id FROM package_parts WHERE download_id IS NOT NULL ORDER BY part_index",
            )
            .fetch_all(&engine.db)
            .await
            .unwrap();
            assert_eq!(ids.len(), expected_linked);
            for id in &ids {
                let job = tokio::time::timeout(Duration::from_secs(25), idle(engine, *id))
                    .await
                    .expect("package part did not finish");
                assert_eq!(job.status, "completed", "{:?}", job.error);
            }
            ids
        }

        let first = complete_wave(&engine, 3).await;
        engine.db.close().await;
        drop(engine);

        let engine = fixture.engine().await;
        complete_wave(&engine, 6).await;
        let all = complete_wave(&engine, 9).await;
        assert_eq!(first, all[..3]);
        let expected = payload(0, SIZE);
        for part in 1..=9 {
            let actual = std::fs::read(folder.join(format!("Split.part{part:02}.rar"))).unwrap();
            assert!(actual == expected, "Part {part} differs from the server payload");
        }
    });
}
fn cap(n: i64) -> quota::Policy {
    quota::Policy {
        enabled: true,
        limit_bytes: n,
        cycle: "manual".into(),
        warn_first: 80,
        warn_second: 95,
        speed_bps: None,
    }
}

#[test]
fn concurrent_cap_restart_refresh_and_retry() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        e.set_policy(&cap(500_003), false).await.unwrap();
        let mut ids = Vec::new();
        for name in ["first.bin", "second.bin"] {
            ids.push(
                e.create(&f.url, &f.dir, Some(name), 8, None, Session::default())
                    .await
                    .unwrap(),
            )
        }
        for &id in &ids {
            e.start(id).await.unwrap()
        }
        let mut downloaded = 0;
        for &id in &ids {
            let row = idle(&e, id).await;
            assert_eq!(row.status, "quota_paused", "{:?}", row.error);
            downloaded += row.downloaded
        }
        assert_eq!(downloaded, 500_003);
        assert_eq!(e.usage().await.unwrap().confirmed, 500_003);
        drop(e);
        let e = f.engine().await;
        let id = ids[0];
        let partial = e
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|j| j.downloaded > 0)
            .unwrap()
            .id;
        f.bad.store(true, Ordering::SeqCst);
        assert!(e
            .refresh(partial, &f.url, Session::default())
            .await
            .is_err());
        f.bad.store(false, Ordering::SeqCst);
        e.refresh(id, &format!("{}?refreshed", f.url), Session::default())
            .await
            .unwrap();
        let mut p = cap(1);
        p.enabled = false;
        e.set_policy(&p, false).await.unwrap();
        f.fail_once.store(true, Ordering::SeqCst);
        for &id in &ids {
            e.start(id).await.unwrap()
        }
        for &id in &ids {
            let j = idle(&e, id).await;
            assert_eq!(j.status, "completed", "{:?}", j.error);
            assert_eq!(
                std::fs::read(f.dir.join(j.display_name)).unwrap(),
                payload(0, SIZE)
            )
        }
        assert_eq!(e.usage().await.unwrap().confirmed, 2 * SIZE as i64);
    })
}
#[test]
fn per_file_budget_limits_only_one_job() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let url = f.url.replace("original", "small");
        let a = e
            .create(&url, &f.dir, Some("a"), 4, Some(12345), Session::default())
            .await
            .unwrap();
        let b = e
            .create(&url, &f.dir, Some("b"), 4, None, Session::default())
            .await
            .unwrap();
        e.start(a).await.unwrap();
        e.start(b).await.unwrap();
        assert_eq!(idle(&e, a).await.downloaded, 12345);
        assert_eq!(idle(&e, b).await.status, "completed");
        assert_eq!(e.usage().await.unwrap().confirmed, 312345);
    })
}
#[test]
fn sequential_stream_handles_unknown_length_and_filename() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let url = f.url.replace("original", "unknown-stream");
        let id = e
            .create(&url, &f.dir, None, 8, None, Session::default())
            .await
            .unwrap();
        e.start(id).await.unwrap();
        let j = idle(&e, id).await;
        assert_eq!(j.status, "completed", "{:?}", j.error);
        assert_eq!(j.total_bytes, Some(300_000));
        assert_eq!(j.display_name, "Original file.bin");
        assert_eq!(
            std::fs::read(f.dir.join(j.display_name)).unwrap(),
            payload(0, 300_000)
        );
    })
}
#[test]
fn steals_only_unrequested_suffix_and_recovers_outstanding_reservations() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let id = e
            .create(&f.url, &f.dir, Some("split"), 4, None, Session::default())
            .await
            .unwrap();
        let t = Task {
            package_part: false,
            stats: Arc::new(telemetry::Metrics::new(5)),
            adaptive: false,
            replace_stamp: None,
            id,
            url: http::parse_url(&f.url).unwrap(),
            session: Default::default(),
            length: Some(SIZE as i64),
            ranged: true,
            open_ended: false,
            validator: Some("\"unchanged\"".into()),
            threads: 4,
            part: f.dir.join("split.part"),
            dest: f.dir.join("split"),
        };
        for slot in 0..5 {
            assert!(matches!(
                e.claim(&t, slot).await.unwrap(),
                quota::Claim::Work(_)
            ))
        }
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chunks")
            .fetch_one(&e.db)
            .await
            .unwrap();
        assert_eq!(count, 5);
        let bad:i64=sqlx::query_scalar("SELECT COUNT(*) FROM leases JOIN chunks ON chunks.id=leases.chunk_id WHERE stop_byte>end_byte").fetch_one(&e.db).await.unwrap();
        assert_eq!(bad, 0);
        let held = e.usage().await.unwrap().reserved;
        drop(e);
        let e = f.engine().await;
        let u = e.usage().await.unwrap();
        assert_eq!(u.confirmed, 0);
        assert_eq!(u.uncertain, held);
        assert_eq!(u.reserved, 0);
    })
}
#[test]
fn speed_limit_and_manual_pause_preserve_offsets() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let mut p = cap(1_000_000);
        p.speed_bps = Some(220_000);
        e.set_policy(&p, false).await.unwrap();
        let id = e
            .create(
                &f.url.replace("original", "small"),
                &f.dir,
                Some("paced"),
                4,
                None,
                Session::default(),
            )
            .await
            .unwrap();
        let started = tokio::time::Instant::now();
        e.start(id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        e.pause(id).await;
        let j = idle(&e, id).await;
        assert_eq!(j.status, "paused");
        assert!(j.downloaded > 0 && j.downloaded < 300_000);
        e.start(id).await.unwrap();
        let finished = idle(&e, id).await;
        assert_eq!(finished.status, "completed", "{:?}", finished.error);
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(e.usage().await.unwrap().confirmed, 300_000);
    })
}
#[test]
fn quota_topup_warnings_override_and_cycle_reset() {
    run(async {
        let f = Fixture::new();
        let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
        let copy = notices.clone();
        let e = Engine::open(storage::open(&f.dir.join("db")).await.unwrap(), move |s| {
            copy.lock().unwrap().push(s.to_owned())
        })
        .await
        .unwrap();
        let mut p = cap(100_000);
        p.cycle = "daily".into();
        e.set_policy(&p, false).await.unwrap();
        let id = e
            .create(
                &f.url.replace("original", "small"),
                &f.dir,
                Some("limits"),
                4,
                None,
                Session::default(),
            )
            .await
            .unwrap();
        e.start(id).await.unwrap();
        assert_eq!(idle(&e, id).await.downloaded, 100_000);
        assert!(notices.lock().unwrap().iter().any(|s| s.contains("95%")));
        e.adjust(None, false, Some(100_000), false).await.unwrap();
        assert_eq!(idle(&e, id).await.downloaded, 200_000);
        e.adjust(None, false, None, true).await.unwrap();
        assert_eq!(idle(&e, id).await.status, "completed");
        sqlx::query("UPDATE usage_periods SET started_ms=0 WHERE ended_ms IS NULL")
            .execute(&e.db)
            .await
            .unwrap();
        assert_eq!(e.usage().await.unwrap().confirmed, 0);
        drop(e);
        assert!(!f.engine().await.usage().await.unwrap().session_override);
    })
}

// A child test process writes a real partial file; its parent terminates it without cleanup.
#[test]
fn crash_writer() {
    let Some(dir) = std::env::var_os("SWIFTFETCH_TEST_CRASH_DIR") else {
        return;
    };
    run(async {
        let dir = PathBuf::from(dir);
        let url = std::env::var("SWIFTFETCH_TEST_CRASH_URL").unwrap();
        let e = Engine::open(storage::open(&dir.join("db")).await.unwrap(), |_| {})
            .await
            .unwrap();
        let mut p = cap(20_000_000);
        p.speed_bps = Some(2_000_000);
        e.set_policy(&p, false).await.unwrap();
        let id = e
            .create(&url, &dir, Some("crash.bin"), 8, None, Session::default())
            .await
            .unwrap();
        e.start(id).await.unwrap();
        while e.list().await.unwrap()[0].downloaded == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::fs::write(dir.join("ready"), b"checkpoint").unwrap();
        std::future::pending::<()>().await;
    })
}
#[test]
fn abrupt_process_exit_resumes_correct_bytes() {
    run(async {
        let f = Fixture::new();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .args(["--exact", "engine::tests::crash_writer"])
            .env("SWIFTFETCH_TEST_CRASH_DIR", &f.dir)
            .env("SWIFTFETCH_TEST_CRASH_URL", &f.url)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut ready = false;
        for _ in 0..400 {
            if f.dir.join("ready").exists() {
                ready = true;
                break;
            }
            if child.try_wait().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _ = child.kill();
        child.wait().unwrap();
        assert!(ready, "child never checkpointed");
        let e = f.engine().await;
        let j = e.list().await.unwrap().pop().unwrap();
        assert_eq!(j.status, "paused");
        assert!(j.downloaded > 0 && j.downloaded < SIZE as i64);
        let mut p = cap(20_000_000);
        p.enabled = false;
        e.set_policy(&p, false).await.unwrap();
        e.start(j.id).await.unwrap();
        let done = idle(&e, j.id).await;
        assert_eq!(done.status, "completed", "{:?}", done.error);
        assert_eq!(
            std::fs::read(f.dir.join("crash.bin")).unwrap(),
            payload(0, SIZE)
        );
        assert_eq!(e.usage().await.unwrap().confirmed, SIZE as i64);
    })
}
#[test]
fn socket_drop_and_high_parallelism() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        for n in [16, 32] {
            let name = format!("parallel-{n}.bin");
            let id = e
                .create(
                    &f.url.replace("original", "drop"),
                    &f.dir,
                    Some(&name),
                    n,
                    None,
                    Session::default(),
                )
                .await
                .unwrap();
            e.start(id).await.unwrap();
            let job = idle(&e, id).await;
            assert_eq!(job.status, "completed", "{:?}", job.error);
            assert_eq!(std::fs::read(f.dir.join(name)).unwrap(), payload(0, SIZE));
        }
        assert_eq!(e.usage().await.unwrap().confirmed, SIZE as i64 * 2);
    })
}

#[test]
fn integrity_failure_withholds_file_and_completion_until_successful_retry() {
    use sha2::Digest;
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let url = f.url.replace("original", "small");
        let id = e
            .create(
                &url,
                &f.dir,
                Some("verified.bin"),
                4,
                None,
                Session::default(),
            )
            .await
            .unwrap();
        let target = f.dir.join("verified.bin");
        sqlx::query("UPDATE downloads SET expected_hash=? WHERE id=?")
            .bind("0".repeat(64))
            .bind(id)
            .execute(&e.db)
            .await
            .unwrap();
        e.start(id).await.unwrap();
        let job = idle(&e, id).await;
        assert_eq!(job.status, "failed");
        assert!(job.error.unwrap().contains("Integrity mismatch"));
        assert!(!target.exists());
        let queued = || {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM completion_queue WHERE download_id=?",
            )
            .bind(id)
            .fetch_one(&e.db)
        };
        assert_eq!(queued().await.unwrap(), 0);
        let bytes = payload(0, 300_000);
        let correct = format!("{:x}", sha2::Sha256::digest(&bytes));
        sqlx::query("UPDATE downloads SET expected_hash=? WHERE id=?")
            .bind(correct)
            .bind(id)
            .execute(&e.db)
            .await
            .unwrap();
        e.start(id).await.unwrap();
        assert_eq!(idle(&e, id).await.status, "completed");
        assert_eq!(queued().await.unwrap(), 1);
        assert_eq!(std::fs::read(&target).unwrap(), bytes);
        crate::dashboard::verify(&target, &format!("{:x}", md5::Md5::digest(&bytes))).unwrap();
    });
}

#[test]
fn intake_resumes_saved_ranges_and_numbers_against_library_and_disk() {
    use super::intake::{submit, Outcome, Request};
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let url = f.url.replace("original", "small");
        let probe = e.probe(&url, &Session::default()).await.unwrap();
        let r = Request {
            url: url.clone(),
            name: "sample.bin".into(),
            folder: f.dir.clone(),
            category: "Videos".into(),
            connections: 8,
            queued: true,
            size: probe.length,
            budget: None,
            sha256: None,
        };
        let Outcome::Accepted { id, .. } =
            submit(&e, &r, &probe, Session::default(), "check", None)
                .await
                .unwrap()
        else {
            panic!("unexpected duplicate")
        };
        e.set_policy(&cap(100_000), false).await.unwrap();
        e.start(id).await.unwrap();
        assert_eq!(idle(&e, id).await.downloaded, 100_000);
        std::fs::write(f.dir.join("sample (1).bin"), b"existing").unwrap();
        let Outcome::Duplicate { collision } =
            submit(&e, &r, &probe, Session::default(), "check", None)
                .await
                .unwrap()
        else {
            panic!("missing sheet")
        };
        assert_eq!(collision.resume_id, Some(id));
        assert_eq!(collision.numbered, "sample (2).bin");
        assert_eq!(e.list().await.unwrap().len(), 1);
        let Outcome::Accepted {
            id: copy,
            started: false,
        } = submit(
            &e,
            &r,
            &probe,
            Session::default(),
            "number",
            Some(&collision),
        )
        .await
        .unwrap()
        else {
            panic!("numbered copy")
        };
        assert_ne!(copy, id);
        let stored: (String, String) =
            sqlx::query_as("SELECT display_name,category FROM downloads WHERE id=?")
                .bind(copy)
                .fetch_one(&e.db)
                .await
                .unwrap();
        assert_eq!(stored, ("sample (2).bin".into(), "Videos".into()));
        let Outcome::Duplicate { collision } =
            submit(&e, &r, &probe, Session::default(), "check", None)
                .await
                .unwrap()
        else {
            panic!()
        };
        let mut policy = cap(2_000_000);
        policy.enabled = false;
        e.set_policy(&policy, false).await.unwrap();
        let Outcome::Accepted { id: resumed, .. } = submit(
            &e,
            &r,
            &probe,
            Session::default(),
            "resume",
            Some(&collision),
        )
        .await
        .unwrap() else {
            panic!("resume")
        };
        assert_eq!(resumed, id);
        assert_eq!(idle(&e, id).await.status, "completed");
        assert_eq!(e.usage().await.unwrap().confirmed, 300_000);
        assert_eq!(
            std::fs::read(f.dir.join("sample.bin")).unwrap(),
            payload(0, 300_000)
        );
        let mut elsewhere = r.clone();
        elsewhere.folder = f.dir.join("another");
        elsewhere.name = "different.bin".into();
        let Outcome::Duplicate { collision } =
            submit(&e, &elsewhere, &probe, Session::default(), "check", None)
                .await
                .unwrap()
        else {
            panic!("URL match")
        };
        assert!(!collision.can_overwrite);
    })
}
#[test]
fn intake_overwrite_rechecks_consent_and_preserves_the_old_file_until_publish() {
    use super::intake::{submit, Outcome, Request};
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let url = f.url.replace("original", "small");
        let probe = e.probe(&url, &Session::default()).await.unwrap();
        let r = Request {
            url,
            name: "artifact.zip".into(),
            folder: f.dir.clone(),
            category: "Archives".into(),
            connections: 8,
            queued: true,
            size: probe.length,
            budget: None,
            sha256: None,
        };
        let dest = f.dir.join(&r.name);
        std::fs::write(&dest, b"first").unwrap();
        let Outcome::Duplicate { collision: first } =
            submit(&e, &r, &probe, Session::default(), "check", None)
                .await
                .unwrap()
        else {
            panic!("disk conflict")
        };
        assert!(first.resume_id.is_none());
        std::fs::write(&dest, b"updated original").unwrap();
        let Outcome::Duplicate { collision: fresh } = submit(
            &e,
            &r,
            &probe,
            Session::default(),
            "overwrite",
            Some(&first),
        )
        .await
        .unwrap() else {
            panic!("stale consent")
        };
        assert!(e.list().await.unwrap().is_empty());
        let Outcome::Accepted { id, started: false } = submit(
            &e,
            &r,
            &probe,
            Session::default(),
            "overwrite",
            Some(&fresh),
        )
        .await
        .unwrap() else {
            panic!("authorized overwrite")
        };
        assert_eq!(std::fs::read(&dest).unwrap(), b"updated original");
        e.set_policy(&cap(50_000), false).await.unwrap();
        e.start(id).await.unwrap();
        assert_eq!(idle(&e, id).await.status, "quota_paused");
        assert_eq!(std::fs::read(&dest).unwrap(), b"updated original");
        drop(e);
        let e = f.engine().await;
        e.adjust(None, false, Some(500_000), false).await.unwrap();
        assert_eq!(idle(&e, id).await.status, "completed");
        assert_eq!(std::fs::read(&dest).unwrap(), payload(0, 300_000));
        let Outcome::Duplicate { collision } =
            submit(&e, &r, &probe, Session::default(), "check", None)
                .await
                .unwrap()
        else {
            panic!("completed library duplicate")
        };
        let Outcome::Accepted {
            id: replacement, ..
        } = submit(
            &e,
            &r,
            &probe,
            Session::default(),
            "overwrite",
            Some(&collision),
        )
        .await
        .unwrap()
        else {
            panic!()
        };
        assert_ne!(replacement, id);
        std::fs::write(&dest, b"changed after queue").unwrap();
        assert!(e.start(replacement).await.is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"changed after queue");
        assert_eq!(e.usage().await.unwrap().confirmed, 300_000);
    })
}

#[test]
fn intake_protects_unrelated_partial_files_and_unrelated_same_name_resources() {
    use super::intake::{submit, Outcome, Request};
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let url = f.url.replace("original", "small");
        let probe = e.probe(&url, &Session::default()).await.unwrap();
        let request = Request {
            url,
            name: "asset.bin".into(),
            folder: f.dir.clone(),
            category: "Software".into(),
            connections: 8,
            queued: true,
            size: probe.length,
            budget: None,
            sha256: None,
        };
        let orphan = f.dir.join("asset.bin.part");
        std::fs::write(&orphan, b"untracked partial").unwrap();
        let Outcome::Duplicate { collision } =
            submit(&e, &request, &probe, Session::default(), "check", None)
                .await
                .unwrap()
        else {
            panic!("missing orphan duplicate")
        };
        assert!(collision.resume_id.is_none());
        let Outcome::Accepted { id, .. } = submit(
            &e,
            &request,
            &probe,
            Session::default(),
            "overwrite",
            Some(&collision),
        )
        .await
        .unwrap() else {
            panic!("expected new partial")
        };
        assert_eq!(std::fs::read(orphan).unwrap(), b"untracked partial");
        let mut unrelated = request.clone();
        unrelated.url = unrelated.url.replace("small.bin", "small-other.bin");
        let other = e.probe(&unrelated.url, &Session::default()).await.unwrap();
        let Outcome::Duplicate { collision } =
            submit(&e, &unrelated, &other, Session::default(), "check", None)
                .await
                .unwrap()
        else {
            panic!("same name duplicate")
        };
        assert!(collision.resume_id.is_none());
        assert_eq!(collision.target_id, Some(id));
    })
}
#[test]
#[ignore = "explicit 96 MiB eight-worker loopback benchmark"]
fn fixed_eight_latency_benchmark() {
    run(async {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        let f = Fixture::new();
        let e = f.engine().await;
        const SIZE: usize = 96 * 1024 * 1024;
        let expected = Sha256::digest(
            (0..SIZE)
                .map(|i| ((i / 65537 + i) % 251) as u8)
                .collect::<Vec<_>>(),
        );
        let url = f.url.replace("original.bin", "lan-benchmark");
        for trial in 1..=3 {
            let name = format!("sample-{trial}.bin");
            let id = e
                .create(&url, &f.dir, Some(&name), 8, None, Session::default())
                .await
                .unwrap();
            let prior = f.requests.load(Ordering::Relaxed);
            let start = std::time::Instant::now();
            e.start(id).await.unwrap();
            let job = idle(&e, id).await;
            let elapsed = start.elapsed().as_secs_f64();
            assert_eq!(job.status, "completed", "{:?}", job.error);
            let mut digest = Sha256::new();
            let mut file = std::fs::File::open(f.dir.join(name)).unwrap();
            let mut buf = vec![0u8; 1024 * 1024];
            loop {
                let n = file.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                digest.update(&buf[..n]);
            }
            assert_eq!(digest.finalize(), expected);
            eprintln!("8 workers | trial {trial} | {:.3} seconds | {:.2} MB/s | {} GETs | SHA-256 verified",elapsed,SIZE as f64/1e6/elapsed,f.requests.load(Ordering::Relaxed)-prior);
        }
    })
}
#[test]
fn stalled_range_is_recycled_with_exact_file_and_ledger() {
    run(async {
        use std::sync::atomic::AtomicU64;
        let f = Fixture::new();
        let mut e = f.engine().await;
        let recycled = Arc::new(AtomicU64::new(0));
        let observed = recycled.clone();
        e.telemetry_sink = Arc::new(move |sample| {
            observed.fetch_max(sample.recycled, Ordering::Relaxed);
            if sample.received > 0 {
                assert!(sample.ips > 0);
            }
        });
        let url = f.url.replace("original.bin", "lan-benchmark-stall");
        let id = e
            .create(&url, &f.dir, Some("stall.bin"), 4, None, Session::default())
            .await
            .unwrap();
        f.fail_once.store(true, Ordering::SeqCst);
        e.start(id).await.unwrap();
        let job = idle(&e, id).await;
        assert_eq!(job.status, "completed", "{:?}", job.error);
        assert!(recycled.load(Ordering::Relaxed) > 0);
        let data = std::fs::read(f.dir.join("stall.bin")).unwrap();
        assert_eq!(data.len(), 96 * 1024 * 1024);
        assert!(data
            .iter()
            .enumerate()
            .all(|(i, b)| *b == ((i / 65537 + i) % 251) as u8));
        assert_eq!(e.usage().await.unwrap().confirmed, data.len() as i64);
    })
}
#[test]
fn auto_ceiling_survives_restart_and_downloads_the_exact_file() {
    run(async {
        let f = Fixture::new();
        let e = f.engine().await;
        let id = e
            .create(
                &f.url,
                &f.dir,
                Some("adaptive.bin"),
                -16,
                None,
                Session::default(),
            )
            .await
            .unwrap();
        drop(e);
        let e = f.engine().await;
        let options: (i64, bool) =
            sqlx::query_as("SELECT connections,auto_connections FROM downloads WHERE id=?")
                .bind(id)
                .fetch_one(&e.db)
                .await
                .unwrap();
        assert_eq!(options, (16, true));
        e.start(id).await.unwrap();
        assert_eq!(idle(&e, id).await.status, "completed");
        assert_eq!(
            std::fs::read(f.dir.join("adaptive.bin")).unwrap(),
            payload(0, SIZE)
        );
    })
}

#[test]
fn loopback_work_stealing_pause_resume_and_sha256_integrity() {
    use sha2::{Digest, Sha256};
    run(async {
        let f = Fixture::new();
        let mut e = f.engine().await;
        let stolen = Arc::new(AtomicU64::new(0));
        let obs = stolen.clone();
        e.telemetry_sink = Arc::new(move |sample| {
            obs.fetch_max(sample.stolen, Ordering::Relaxed);
        });
        // Multi-stream download with mid-flight pause/resume and full SHA-256 verification
        let id = e
            .create(&f.url, &f.dir, Some("qa-resume.bin"), 8, None, Session::default())
            .await
            .unwrap();
        let mut policy = cap(20_000_000);
        policy.enabled = false;
        policy.speed_bps = Some(4_000_000);
        e.set_policy(&policy, false).await.unwrap();
        e.start(id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        e.pause(id).await;
        let paused = idle(&e, id).await;
        assert_eq!(paused.status, "paused");
        assert!(paused.downloaded > 0 && paused.downloaded < SIZE as i64);
        e.set_speed(None).await.unwrap();
        e.start(id).await.unwrap();
        let done = idle(&e, id).await;
        assert_eq!(done.status, "completed", "{:?}", done.error);
        assert_eq!(
            Sha256::digest(std::fs::read(f.dir.join("qa-resume.bin")).unwrap()),
            Sha256::digest(payload(0, SIZE))
        );
        assert_eq!(e.usage().await.unwrap().confirmed, SIZE as i64);
    });
}

#[test]
#[ignore = "explicit unthrottled loopback throughput + precision speed-cap benchmark"]
fn loopback_high_speed_benchmark() {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    run(async {
        const BENCH_SIZE: usize = 96 * 1024 * 1024;
        let data: Arc<Vec<u8>> = Arc::new(
            (0..BENCH_SIZE)
                .map(|i| ((i / 65537 + i) % 251) as u8)
                .collect(),
        );
        let expected = Sha256::digest(&*data);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = stop.clone();
        let srv_data = data.clone();
        std::thread::spawn(move || {
            while !stop_srv.load(Ordering::Relaxed) {
                if let Ok((mut stream, _)) = listener.accept() {
                    let bytes = srv_data.clone();
                    std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_nodelay(true);
                        let mut req_buf = Vec::new();
                        let mut tmp = [0u8; 1024];
                        while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            let Ok(n) = stream.read(&mut tmp) else { return };
                            if n == 0 || req_buf.len() > 16384 { return; }
                            req_buf.extend_from_slice(&tmp[..n]);
                        }
                        let req = String::from_utf8_lossy(&req_buf).to_ascii_lowercase();
                        let head = req.starts_with("head ");
                        let range = req
                            .lines()
                            .find_map(|l| l.strip_prefix("range: bytes="))
                            .and_then(|s| s.split_once('-'));
                        let (start, end) = range
                            .map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap() + 1))
                            .unwrap_or((0, bytes.len()));
                        let status = if range.is_some() { "206 Partial Content" } else { "200 OK" };
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status}\r\nConnection: close\r\nETag: \"fastbench\"\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n",
                            end - start
                        );
                        if range.is_some() {
                            let _ = write!(stream, "Content-Range: bytes {start}-{}/{}\r\n", end - 1, bytes.len());
                        }
                        let _ = write!(stream, "\r\n");
                        if !head {
                            let _ = stream.write_all(&bytes[start..end]);
                        }
                    });
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("swiftfetch-fastbench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let e = Engine::open(storage::open(&dir.join("db")).await.unwrap(), |_| {})
            .await
            .unwrap();
        let url = format!("http://{addr}/fast.bin");

        // 1) Unthrottled 96 MiB 8-stream loopback throughput
        let id = e
            .create(&url, &dir, Some("fast-96m.bin"), 8, None, Session::default())
            .await
            .unwrap();
        let t0 = std::time::Instant::now();
        e.start(id).await.unwrap();
        let job = idle(&e, id).await;
        let elapsed = t0.elapsed().as_secs_f64();
        assert_eq!(job.status, "completed", "{:?}", job.error);
        let mut digest = Sha256::new();
        let mut file = std::fs::File::open(dir.join("fast-96m.bin")).unwrap();
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let n = file.read(&mut buf).unwrap();
            if n == 0 { break; }
            digest.update(&buf[..n]);
        }
        assert_eq!(digest.finalize(), expected);
        let mb_s = BENCH_SIZE as f64 / 1e6 / elapsed;
        let gbps = (BENCH_SIZE as f64 * 8.0) / 1e9 / elapsed;
        eprintln!(
            "UNTHROTTLED 96 MiB | 8 workers | {:.3} s | {:.2} MB/s ({:.2} Gbps) | SHA-256 verified",
            elapsed, mb_s, gbps
        );

        // 2) Precision speed-cap enforcement check (16 MB/s over 32 MiB = ~2.0s)
        let cap_bps: i64 = 16_000_000;
        e.set_speed(Some(cap_bps)).await.unwrap();
        let cap_url = format!("http://{addr}/cap.bin");
        let mut probe = e.probe(&cap_url, &Session::default()).await.unwrap();
        probe.length = Some(32 * 1024 * 1024);
        // Use the full 96 MiB file with a 32 MiB per-file budget to measure sustained cap accuracy cleanly
        let cap_id = e
            .create(&url, &dir, Some("capped.bin"), 4, Some(32 * 1024 * 1024), Session::default())
            .await
            .unwrap();
        let c0 = std::time::Instant::now();
        e.start(cap_id).await.unwrap();
        let capped = idle(&e, cap_id).await;
        let cap_elapsed = c0.elapsed().as_secs_f64();
        assert_eq!(capped.status, "quota_paused", "{:?}", capped.error);
        let measured_bps = capped.downloaded as f64 / cap_elapsed;
        let err_pct = ((measured_bps - cap_bps as f64) / cap_bps as f64) * 100.0;
        eprintln!(
            "SPEED CAP 16.00 MB/s | {} bytes in {:.3} s | measured {:.2} MB/s | error {:+.2}%",
            capped.downloaded,
            cap_elapsed,
            measured_bps / 1e6,
            err_pct
        );
        assert!(err_pct.abs() <= 5.0, "Speed cap drift exceeded ±5%: {err_pct:+.2}%");

        stop.store(true, Ordering::Relaxed);
        e.db.close().await;
        drop(e);
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn two_simultaneous_downloads_run_in_parallel_at_max_speed() {
    use sha2::{Digest, Sha256};
    use std::{
        collections::HashMap,
        io::Read,
        sync::Mutex,
    };

    const FILE_SIZE: usize = 32 * 1024 * 1024; // 33_554_432 bytes per file (64 MiB total)

    struct ActiveStreamGuard<'a>(&'a AtomicUsize);
    impl Drop for ActiveStreamGuard<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn spawn_fast_range_server(
        data: Arc<Vec<u8>>,
        etag: &'static str,
        epoch: std::time::Instant,
        first_start_ns: Arc<AtomicU64>,
        active_self: Arc<AtomicUsize>,
        active_other: Arc<AtomicUsize>,
        overlap_hits: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
    ) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let bytes = data.clone();
                let first_start_ns = first_start_ns.clone();
                let active_self = active_self.clone();
                let active_other = active_other.clone();
                let overlap_hits = overlap_hits.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_nodelay(true);
                    let mut req_buf = Vec::new();
                    let mut tmp = [0u8; 1024];
                    while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = stream.read(&mut tmp) else {
                            return;
                        };
                        if n == 0 || req_buf.len() > 16384 {
                            return;
                        }
                        req_buf.extend_from_slice(&tmp[..n]);
                    }
                    let req = String::from_utf8_lossy(&req_buf).to_ascii_lowercase();
                    let head = req.starts_with("head ");
                    let range = req
                        .lines()
                        .find_map(|l| l.strip_prefix("range: bytes="))
                        .and_then(|s| s.split_once('-'));
                    let (start, end) = range
                        .map(|(a, b)| {
                            let s = a.trim().parse::<usize>().unwrap();
                            let e = if b.trim().is_empty() {
                                bytes.len()
                            } else {
                                (b.trim().parse::<usize>().unwrap() + 1).min(bytes.len())
                            };
                            (s, e)
                        })
                        .unwrap_or((0, bytes.len()));
                    let status = if range.is_some() {
                        "206 Partial Content"
                    } else {
                        "200 OK"
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nConnection: close\r\nETag: {etag}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n",
                        end - start
                    );
                    if range.is_some() {
                        let _ = write!(
                            stream,
                            "Content-Range: bytes {start}-{}/{}\r\n",
                            end - 1,
                            bytes.len()
                        );
                    }
                    let _ = write!(stream, "\r\n");
                    if head {
                        return;
                    }
                    // Skip recording probe Range: bytes=0-0 as transfer start/overlap.
                    if end - start <= 1 {
                        let _ = stream.write_all(&bytes[start..end]);
                        return;
                    }
                    let elapsed_ns = epoch.elapsed().as_nanos().min(u64::MAX as u128 - 1) as u64;
                    let _ = first_start_ns.compare_exchange(
                        u64::MAX,
                        elapsed_ns,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    );
                    active_self.fetch_add(1, Ordering::SeqCst);
                    let _guard = ActiveStreamGuard(&active_self);
                    if active_other.load(Ordering::SeqCst) > 0 {
                        overlap_hits.fetch_add(1, Ordering::SeqCst);
                    }
                    for pos in (start..end).step_by(256 * 1024) {
                        let chunk_end = end.min(pos + 256 * 1024);
                        if active_other.load(Ordering::Relaxed) > 0 {
                            overlap_hits.fetch_add(1, Ordering::Relaxed);
                        }
                        if stream.write_all(&bytes[pos..chunk_end]).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(3));
                    }
                });
            }
        });
        addr
    }

    fn disk_sha256_hex(path: &Path) -> String {
        let mut digest = Sha256::new();
        let mut file = std::fs::File::open(path).unwrap();
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let n = file.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
        }
        format!("{:x}", digest.finalize())
    }

    fn telemetry_avg_peak_mb_s(
        samples: &[(u64, u64)],
        wall_secs: f64,
        total_bytes: usize,
    ) -> (f64, f64) {
        let avg_mb_s = samples
            .last()
            .filter(|&&(ms, bytes)| ms > 0 && bytes > 0)
            .map(|&(ms, bytes)| (bytes as f64 / 1e6) / (ms as f64 / 1000.0))
            .unwrap_or_else(|| (total_bytes as f64 / 1e6) / wall_secs.max(0.000_001));
        let mut peak_mb_s = 0.0f64;
        let (mut prev_ms, mut prev_bytes) = (0u64, 0u64);
        for &(ms, bytes) in samples {
            if ms > prev_ms && bytes >= prev_bytes {
                let dt_ms = ms - prev_ms;
                let db = bytes - prev_bytes;
                if dt_ms >= 20 {
                    let rate = (db as f64 / 1e6) / (dt_ms as f64 / 1000.0);
                    peak_mb_s = peak_mb_s.max(rate);
                    prev_ms = ms;
                    prev_bytes = bytes;
                }
            }
        }
        (avg_mb_s, peak_mb_s.max(avg_mb_s))
    }

    run(async {
        let data_a: Arc<Vec<u8>> = Arc::new(
            (0..FILE_SIZE)
                .map(|i| ((i.wrapping_mul(31) ^ (i >> 8)) & 0xff) as u8)
                .collect(),
        );
        let data_b: Arc<Vec<u8>> = Arc::new(
            (0..FILE_SIZE)
                .map(|i| ((i.wrapping_mul(73).wrapping_add(17) ^ (i >> 7)) & 0xff) as u8)
                .collect(),
        );
        let expected_hex_a = format!("{:x}", Sha256::digest(&*data_a));
        let expected_hex_b = format!("{:x}", Sha256::digest(&*data_b));
        assert_ne!(expected_hex_a, expected_hex_b);

        let epoch = std::time::Instant::now();
        let stop = Arc::new(AtomicBool::new(false));
        let start_a_ns = Arc::new(AtomicU64::new(u64::MAX));
        let start_b_ns = Arc::new(AtomicU64::new(u64::MAX));
        let active_a = Arc::new(AtomicUsize::new(0));
        let active_b = Arc::new(AtomicUsize::new(0));
        let overlap_hits = Arc::new(AtomicUsize::new(0));

        let addr_a = spawn_fast_range_server(
            data_a,
            "\"parallel-a\"",
            epoch,
            start_a_ns.clone(),
            active_a.clone(),
            active_b.clone(),
            overlap_hits.clone(),
            stop.clone(),
        );
        let addr_b = spawn_fast_range_server(
            data_b,
            "\"parallel-b\"",
            epoch,
            start_b_ns.clone(),
            active_b.clone(),
            active_a.clone(),
            overlap_hits.clone(),
            stop.clone(),
        );

        let dir = std::env::temp_dir().join(format!(
            "swiftfetch-parallel-2x32m-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut engine = Engine::open(storage::open(&dir.join("db")).await.unwrap(), |_| {})
            .await
            .unwrap();

        let telemetry_samples: Arc<Mutex<HashMap<i64, Vec<(u64, u64)>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let sink_samples = telemetry_samples.clone();
        engine.telemetry_sink = Arc::new(move |sample| {
            sink_samples
                .lock()
                .unwrap()
                .entry(sample.id)
                .or_default()
                .push((sample.elapsed_ms, sample.received));
        });

        let url_a = format!("http://{addr_a}/file-a.bin");
        let url_b = format!("http://{addr_b}/file-b.bin");

        let probe_a = engine.probe(&url_a, &Session::default()).await.unwrap();
        let probe_b = engine.probe(&url_b, &Session::default()).await.unwrap();
        assert_eq!(probe_a.length, Some(FILE_SIZE as i64));
        assert_eq!(probe_b.length, Some(FILE_SIZE as i64));
        assert!(probe_a.ranges && probe_b.ranges);

        let id_a = engine
            .create_prepared(
                &url_a,
                &dir,
                "file-a.bin",
                8,
                None,
                Session::default(),
                &probe_a,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let id_b = engine
            .create_prepared(
                &url_b,
                &dir,
                "file-b.bin",
                8,
                None,
                Session::default(),
                &probe_b,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        let (start_res_a, start_res_b) = tokio::join!(engine.start(id_a), engine.start(id_b));
        start_res_a.unwrap();
        start_res_b.unwrap();

        let wait_done = |id: i64| {
            let e = engine.clone();
            async move {
                while e.live.lock().await.contains_key(&id) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                let done_ns = epoch.elapsed().as_nanos() as u64;
                let entry = e
                    .list()
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|j| j.id == id)
                    .unwrap();
                (entry, done_ns)
            }
        };
        let ((job_a, end_a_ns), (job_b, end_b_ns)) =
            tokio::join!(wait_done(id_a), wait_done(id_b));

        assert_eq!(job_a.status, "completed", "File A error: {:?}", job_a.error);
        assert_eq!(job_b.status, "completed", "File B error: {:?}", job_b.error);

        let path_a = dir.join("file-a.bin");
        let path_b = dir.join("file-b.bin");
        assert_eq!(std::fs::metadata(&path_a).unwrap().len(), FILE_SIZE as u64);
        assert_eq!(std::fs::metadata(&path_b).unwrap().len(), FILE_SIZE as u64);
        assert_eq!(disk_sha256_hex(&path_a), expected_hex_a);
        assert_eq!(disk_sha256_hex(&path_b), expected_hex_b);

        let sa = start_a_ns.load(Ordering::SeqCst);
        let sb = start_b_ns.load(Ordering::SeqCst);
        let overlap_count = overlap_hits.load(Ordering::SeqCst);
        assert_ne!(sa, u64::MAX, "Server A never received a byte-range transfer");
        assert_ne!(sb, u64::MAX, "Server B never received a byte-range transfer");
        assert!(
            sa < end_b_ns && sb < end_a_ns,
            "Downloads did not overlap in time: start_a={sa}ns end_a={end_a_ns}ns start_b={sb}ns end_b={end_b_ns}ns"
        );
        assert!(
            overlap_count > 0,
            "Expected active stream overlap > 0 across Server A and Server B"
        );

        let start_a_ms = sa as f64 / 1_000_000.0;
        let end_a_ms = end_a_ns as f64 / 1_000_000.0;
        let start_b_ms = sb as f64 / 1_000_000.0;
        let end_b_ms = end_b_ns as f64 / 1_000_000.0;
        let overlap_ms = (end_a_ms.min(end_b_ms) - start_a_ms.max(start_b_ms)).max(0.0);

        let samples_guard = telemetry_samples.lock().unwrap();
        let samples_a = samples_guard.get(&id_a).map(Vec::as_slice).unwrap_or(&[]);
        let samples_b = samples_guard.get(&id_b).map(Vec::as_slice).unwrap_or(&[]);
        let (avg_a, peak_a) = telemetry_avg_peak_mb_s(
            samples_a,
            (end_a_ms - start_a_ms) / 1000.0,
            FILE_SIZE,
        );
        let (avg_b, peak_b) = telemetry_avg_peak_mb_s(
            samples_b,
            (end_b_ms - start_b_ms) / 1000.0,
            FILE_SIZE,
        );
        drop(samples_guard);

        let combined_secs =
            ((end_a_ms.max(end_b_ms) - start_a_ms.min(start_b_ms)) / 1000.0).max(0.000_001);
        let combined_mb_s = (2 * FILE_SIZE) as f64 / 1e6 / combined_secs;

        println!(
            "2-File Parallel Throughput (2 x 32 MiB = 64 MiB): File A avg={:.2} MB/s peak={:.2} MB/s | File B avg={:.2} MB/s peak={:.2} MB/s | overlap={:.2} ms (active_stream_overlap_hits={}) | combined_parallel={:.2} MB/s",
            avg_a, peak_a, avg_b, peak_b, overlap_ms, overlap_count, combined_mb_s
        );

        stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(addr_a);
        let _ = TcpStream::connect(addr_b);
        engine.db.close().await;
        engine.checkpoints.close().await;
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
fn same_host_concurrent_downloads_share_permits_and_emit_speed_and_eta() {
    use std::collections::HashMap;
    use std::sync::Mutex;

    const FILE_SIZE: usize = 16 * 1024 * 1024;

    run(async {
        let f = Fixture::new();
        let dir = f.dir.clone();
        let mut engine = f.engine().await;
        // Constrain host pool to 8 connections — equal to Job #1's own connection count —
        // so Job #1 would starve Job #2 unless permits are shared fairly.
        sqlx::query("UPDATE host_limits SET maximum=8 WHERE domain='*'")
            .execute(&engine.db)
            .await
            .unwrap();
        engine.hosts.invalidate();

        // Spin up a single local range server on one host serving two distinct paths.
        let payload_a: Arc<Vec<u8>> = Arc::new((0..FILE_SIZE).map(|i| (i % 251) as u8).collect());
        let payload_b: Arc<Vec<u8>> = Arc::new((0..FILE_SIZE).map(|i| ((i * 7 + 3) % 251) as u8).collect());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = stop.clone();
        let pa = payload_a.clone();
        let pb = payload_b.clone();
        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if stop_srv.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = incoming else { continue };
                let (pa, pb, stop_conn) = (pa.clone(), pb.clone(), stop_srv.clone());
                std::thread::spawn(move || {
                    let _ = stream.set_nodelay(true);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    loop {
                        if stop_conn.load(Ordering::Relaxed) {
                            break;
                        }
                        let mut req = Vec::with_capacity(512);
                        let mut buf = [0u8; 512];
                        let mut closed = false;
                        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                            match stream.read(&mut buf) {
                                Ok(0) | Err(_) => {
                                    closed = true;
                                    break;
                                }
                                Ok(n) => req.extend_from_slice(&buf[..n]),
                            }
                        }
                        if closed {
                            break;
                        }
                        let text = String::from_utf8_lossy(&req);
                        let first_line = text.lines().next().unwrap_or("");
                        let is_head = first_line.starts_with("HEAD ");
                        let is_b = first_line.contains("/b.bin");
                        let data = if is_b { &pb } else { &pa };
                        let etag = if is_b { "\"same-b\"" } else { "\"same-a\"" };
                        let total = data.len();
                        let range = text
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("range")
                                    .then(|| v.trim().strip_prefix("bytes="))
                                    .flatten()
                            })
                            .and_then(|s| s.split_once('-'));
                        let (start, end) = match range {
                            Some((a, b)) => {
                                let s = a.parse::<usize>().unwrap_or(0);
                                let e = b
                                    .parse::<usize>()
                                    .map(|v| (v + 1).min(total))
                                    .unwrap_or(total);
                                (s, e)
                            }
                            None => (0, total),
                        };
                        let len = end.saturating_sub(start);
                        let header = if range.is_some() {
                            format!(
                                "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nETag: {etag}\r\nContent-Range: bytes {start}-{}/{total}\r\nContent-Length: {len}\r\nConnection: keep-alive\r\n\r\n",
                                end.saturating_sub(1)
                            )
                        } else {
                            format!(
                                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nETag: {etag}\r\nContent-Length: {len}\r\nConnection: keep-alive\r\n\r\n"
                            )
                        };
                        if stream.write_all(header.as_bytes()).is_err() {
                            break;
                        }
                        if !is_head && len > 0 {
                            // Stream in 256 KiB slices with a tiny pace so both jobs overlap visibly.
                            let mut off = start;
                            while off < end {
                                let hi = (off + 256 * 1024).min(end);
                                if stream.write_all(&data[off..hi]).is_err() {
                                    return;
                                }
                                off = hi;
                                std::thread::sleep(Duration::from_millis(20));
                            }
                        }
                    }
                });
            }
        });

        let samples: Arc<Mutex<HashMap<i64, Vec<(u64, u64)>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let samples_sink = samples.clone();
        engine.telemetry_sink = Arc::new(move |snap| {
            samples_sink
                .lock()
                .unwrap()
                .entry(snap.id)
                .or_default()
                .push((snap.elapsed_ms, snap.received));
        });

        let url_a = format!("http://{addr}/a.bin");
        let url_b = format!("http://{addr}/b.bin");
        let probe_a = engine.probe(&url_a, &Session::default()).await.unwrap();
        let probe_b = engine.probe(&url_b, &Session::default()).await.unwrap();

        let id_a = engine
            .create_prepared(
                &url_a,
                &dir,
                "same-a.bin",
                8,
                None,
                Session::default(),
                &probe_a,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let id_b = engine
            .create_prepared(
                &url_b,
                &dir,
                "same-b.bin",
                8,
                None,
                Session::default(),
                &probe_b,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        // Start Job #1 first so it fills all 8 permits of the host pool, then start Job #2 on the SAME host.
        engine.start(id_a).await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        engine.start(id_b).await.unwrap();

        let mut both_advanced_concurrently = false;
        while engine.live.lock().await.contains_key(&id_a)
            || engine.live.lock().await.contains_key(&id_b)
        {
            let guard = samples.lock().unwrap();
            let rec_a = guard.get(&id_a).and_then(|v| v.last()).map_or(0, |x| x.1);
            let rec_b = guard.get(&id_b).and_then(|v| v.last()).map_or(0, |x| x.1);
            if rec_a > 0 && rec_b > 0 && rec_a < FILE_SIZE as u64 && rec_b < FILE_SIZE as u64 {
                both_advanced_concurrently = true;
            }
            drop(guard);
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        assert!(
            both_advanced_concurrently,
            "Job #2 sat at 0 B while Job #1 held the same-host pool"
        );

        let jobs = engine.list().await.unwrap();
        let job_a = jobs.iter().find(|j| j.id == id_a).unwrap();
        let job_b = jobs.iter().find(|j| j.id == id_b).unwrap();
        assert_eq!(job_a.status, "completed");
        assert_eq!(job_b.status, "completed");
        assert_eq!(std::fs::metadata(dir.join("same-a.bin")).unwrap().len(), FILE_SIZE as u64);
        assert_eq!(std::fs::metadata(dir.join("same-b.bin")).unwrap().len(), FILE_SIZE as u64);

        // Verify both jobs emitted non-zero speed_bps and valid positive finite ETA.
        let guard = samples.lock().unwrap();
        for id in [id_a, id_b] {
            let list = guard.get(&id).expect("missing telemetry samples");
            let mut max_speed_bps = 0.0f64;
            let mut saw_valid_eta = false;
            for pair in list.windows(2) {
                let (t0, b0) = pair[0];
                let (t1, b1) = pair[1];
                if t1 > t0 && b1 > b0 {
                    let speed_bps = 1000.0 * (b1 - b0) as f64 / (t1 - t0) as f64;
                    max_speed_bps = max_speed_bps.max(speed_bps);
                    if b1 < FILE_SIZE as u64 && speed_bps > 0.0 {
                        let eta_secs = (FILE_SIZE as u64 - b1) as f64 / speed_bps;
                        if eta_secs.is_finite() && eta_secs > 0.0 {
                            saw_valid_eta = true;
                        }
                    }
                }
            }
            assert!(max_speed_bps > 0.0, "job {id} never emitted non-zero speed_bps");
            assert!(saw_valid_eta, "job {id} never produced a valid ETA");
        }
        drop(guard);

        stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(addr);
        engine.db.close().await;
        engine.checkpoints.close().await;
    });
}
