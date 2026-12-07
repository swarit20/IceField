pub(crate) mod disk;
pub mod http;
pub mod intake;
mod pipeline;
pub mod quota;
pub mod telemetry;
#[cfg(test)]
mod tests;
mod transfer;
pub(crate) mod transport;
pub mod refresh;
pub(crate) mod session_store;

use anyhow::{ensure, Context, Result};
use http::{Probe, Session};
use serde::Serialize;
use sqlx::SqlitePool;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;
use transport::Transport as Client;
const WINDOW: i64 = 1024 * 1024;
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
#[derive(Clone)]
pub struct Engine {
    pub db: SqlitePool,
    pub queue_power: Arc<std::sync::Mutex<crate::queue_power::QueuePower>>,
    pub completion_ready: Arc<tokio::sync::Notify>,
    pub package_ready: Arc<tokio::sync::Notify>,
    checkpoints: SqlitePool,
    client: Client,
    pub hosts: Arc<crate::host_limits::Hosts>,
    pub telemetry_sink: Arc<dyn Fn(&telemetry::Snapshot) + Send + Sync>,
    gate: Arc<Mutex<()>>,
    pub control: Arc<Mutex<()>>,
    live: Arc<Mutex<HashMap<i64, Arc<AtomicBool>>>>,
    sessions: Arc<Mutex<HashMap<i64, Session>>>,
    received: Arc<AtomicU64>,
    pub(crate) speed: Arc<AtomicU64>,
    pace_epoch: tokio::time::Instant,
    next_permit_us: Arc<AtomicU64>,
    pub bypass: Arc<AtomicBool>,
    notice: Arc<dyn Fn(&str) + Send + Sync>,
}
#[derive(Clone)]
struct Task {
    id: i64,
    url: reqwest::Url,
    session: Session,
    length: Option<i64>,
    ranged: bool,
    open_ended: bool,
    validator: Option<String>,
    threads: i64,
    adaptive: bool,
    stats: Arc<telemetry::Metrics>,
    part: PathBuf,
    dest: PathBuf,
    replace_stamp: Option<String>,
    package_part: bool,
}
#[derive(Serialize, sqlx::FromRow)]
pub struct Entry {
    pub id: i64,
    pub display_name: String,
    pub status: String,
    pub total_bytes: Option<i64>,
    pub downloaded: i64,
    pub connections: i64,
    pub error: Option<String>,
    pub budget_bytes: Option<i64>,
    pub accepts_ranges: Option<bool>,
}
pub fn valid_name(s: &str) -> bool {
    let dev = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !s.is_empty()
        && s.chars().count() <= 240
        && s.len() <= 255
        && !s.ends_with(['.', ' '])
        && !s.starts_with('.')
        && !s
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
        && !["CON", "AUX", "PRN", "NUL", "CONIN$", "CONOUT$"].contains(&dev.as_str())
        && !["COM", "LPT"].iter().any(|p| {
            dev.strip_prefix(p)
                .is_some_and(|v| v.len() == 1 && v.as_bytes()[0].is_ascii_digit())
        })
}
impl Engine {
    pub async fn open(
        db: SqlitePool,
        notice: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Self> {
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("INSERT INTO interrupted_reservations(download_id,period_id,bytes) SELECT download_id,period_id,held FROM leases JOIN chunks ON chunks.id=leases.chunk_id WHERE held>0").execute(&mut *tx).await?;
        sqlx::query("DELETE FROM leases").execute(&mut *tx).await?;
        sqlx::query("UPDATE downloads SET status='paused' WHERE status IN ('probing','active')")
            .execute(&mut *tx)
            .await?;
        quota::rotate(&mut tx, None, true).await?;
        let rate: Option<i64> = sqlx::query_scalar("SELECT speed_bps FROM quota_policy")
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        let finishing:Vec<(i64,String,String,i64)>=sqlx::query_as("SELECT id,part_path,destination_path,total_bytes FROM downloads WHERE status='verifying'").fetch_all(&db).await?;
        for (id, part, dest, length) in finishing {
            #[cfg(unix)]
            if let (Ok(a), Ok(b)) = (std::fs::metadata(&part), std::fs::metadata(&dest)) {
                use std::os::unix::fs::MetadataExt;
                if a.ino() == b.ino() && a.dev() == b.dev() && a.len() == length as u64 {
                    std::fs::remove_file(&part)?;
                    std::fs::File::open(Path::new(&dest).parent().context("Invalid target")?)?
                        .sync_all()?;
                }
            }
            let published = !Path::new(&part).exists()
                && std::fs::metadata(&dest).is_ok_and(|v| v.len() == length as u64);
            sqlx::query("UPDATE downloads SET status=? WHERE id=?")
                .bind(if published { "completed" } else { "paused" })
                .bind(id)
                .execute(&db)
                .await?;
        }
        // NORMAL is sufficient for batched offsets after sync_data. FULL reservation,
        // lease-release and publication transactions also sync the preceding WAL frames.
        let options = db
            .connect_options()
            .as_ref()
            .clone()
            .synchronous(sqlx::sqlite::SqliteSynchronous::Normal);
        let checkpoints = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        Ok(Self {
            db,
            checkpoints,
            completion_ready: Default::default(),
            package_ready: Default::default(),
            client: http::client()?,
            hosts: Default::default(),
            queue_power: Default::default(),
            telemetry_sink: Arc::new(|_| {}),
            gate: Default::default(),
            control: Default::default(),
            live: Default::default(),
            sessions: Default::default(),
            received: Default::default(),
            pace_epoch: tokio::time::Instant::now(),
            next_permit_us: Arc::new(AtomicU64::new(0)),
            speed: Arc::new(AtomicU64::new(rate.unwrap_or(0) as u64)),
            bypass: Default::default(),
            notice: Arc::new(notice),
        })
    }
    pub(crate) fn http_client(&self) -> transport::Transport {
        self.client.clone()
    }
    pub async fn list(&self) -> Result<Vec<Entry>> {
        Ok(sqlx::query_as("SELECT d.id,display_name,status,total_bytes,COALESCE(SUM(next_byte-start_byte),0) AS downloaded,connections,error,budget_bytes,accepts_ranges FROM downloads d LEFT JOIN chunks c ON c.download_id=d.id GROUP BY d.id ORDER BY d.id DESC").fetch_all(&self.db).await?)
    }
    pub async fn probe(&self, url: &str, session: &Session) -> Result<Probe> {
        http::probe(&self.client, &http::parse_url(url)?, session).await
    }
    pub async fn probe_browser(&self, url: &str, session: &Session) -> Result<Probe> {
        let url = http::parse_url(url)?;
        let ranged = http::probe_get(&self.client, &url, session, None).await;
        match ranged {
            Ok(probe) if !crate::resolvers::is_html(probe.mime.as_deref()) => Ok(probe),
            // Some document services serve their viewer to a Range request and
            // the actual attachment to an ordinary authenticated GET.
            prior => match http::probe_full(&self.client, &url, session, None).await {
                Ok(full) => Ok(full),
                Err(_) => prior,
            },
        }
    }
    #[cfg(test)]
    pub async fn create(
        &self,
        url: &str,
        folder: &Path,
        name: Option<&str>,
        threads: i64,
        budget: Option<i64>,
        session: Session,
    ) -> Result<i64> {
        ensure!(
            [4, 8, 16, 32, -8, -16, -32].contains(&threads) && budget.is_none_or(|n| n >= 0),
            "Invalid connection count or data budget"
        );
        let p = self.probe(url, &session).await?;
        let name = name.unwrap_or(&p.name);
        self.create_prepared(
            url, folder, name, threads, budget, session, &p, None, None, None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_prepared(
        &self,
        url: &str,
        folder: &Path,
        name: &str,
        threads: i64,
        budget: Option<i64>,
        session: Session,
        p: &Probe,
        expected_sha256: Option<&str>,
        category: Option<&str>,
        replacement: Option<&intake::Collision>,
    ) -> Result<i64> {
        self.create_linked(
            url,
            folder,
            name,
            threads,
            budget,
            session,
            p,
            expected_sha256,
            category,
            replacement,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create_linked(
        &self,
        url: &str,
        folder: &Path,
        name: &str,
        threads: i64,
        budget: Option<i64>,
        session: Session,
        p: &Probe,
        expected_sha256: Option<&str>,
        category: Option<&str>,
        replacement: Option<&intake::Collision>,
        package_part: Option<i64>,
    ) -> Result<i64> {
        ensure!(
            [4, 8, 16, 32, -8, -16, -32].contains(&threads),
            "Invalid connection count"
        );
        let adaptive = threads < 0;
        let threads = threads.abs();
        ensure!(valid_name(name), "Choose a valid filename");
        tokio::fs::create_dir_all(folder).await?;
        let folder = tokio::fs::canonicalize(folder).await?;
        let dest = folder.join(name);
        let original_stamp = replacement.and_then(|r| r.stamp.as_deref());
        ensure!(
            disk::stamp(&dest)?.as_deref() == original_stamp,
            "Destination changed. Review the duplicate again."
        );
        let supplied = expected_sha256.map(str::trim).filter(|s| !s.is_empty());
        if let (Some(a), Some(b)) = (supplied, p.repr_sha256.as_deref()) {
            ensure!(
                a.eq_ignore_ascii_case(b),
                "The supplied checksum differs from the server’s SHA-256."
            );
        }
        let hash = supplied
            .or(p.repr_sha256.as_deref())
            .unwrap_or("")
            .to_ascii_lowercase();
        ensure!(
            hash.is_empty() || hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "Enter a 64-digit SHA-256 checksum"
        );
        let mode = if !p.ranges || p.length.is_none() {
            "single"
        } else if p.validator().is_some() {
            "verified"
        } else if !hash.is_empty() {
            "sha256"
        } else {
            "unversioned"
        };
        let range = matches!(mode, "verified" | "sha256");
        let mut tx = self.db.begin_with("BEGIN IMMEDIATE").await?;
        crate::space::check(&folder, p.length.map(|n| n as u64)).await?;
        let id: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id),0)+1 FROM downloads")
            .fetch_one(&mut *tx)
            .await?;
        let part = if replacement.is_some() {
            let nonce: String = sqlx::query_scalar("SELECT lower(hex(randomblob(12)))")
                .fetch_one(&mut *tx)
                .await?;
            folder.join(format!("{name}.{nonce}.part"))
        } else {
            folder.join(format!("{name}.part"))
        };
        let mut old_part: Option<String> = None;
        let mut replaced_credential:Option<String> = None;
        if let Some(old_id) = replacement.and_then(|r| r.target_id) {
            old_part = sqlx::query_scalar(
                "SELECT part_path FROM downloads WHERE id=? AND status NOT IN ('completed','deleted_threat')",
            )
            .bind(old_id)
            .fetch_optional(&mut *tx)
            .await?;
            replaced_credential=sqlx::query_scalar("SELECT credential FROM refreshed_sources WHERE download_id=?").bind(old_id).fetch_optional(&mut *tx).await?.flatten();
            sqlx::query("DELETE FROM downloads WHERE id=?")
                .bind(old_id)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("INSERT INTO downloads(id,source_url,display_name,destination_path,part_path,total_bytes,accepts_ranges,etag,last_modified,connections,budget_bytes,created_ms,updated_ms,category,replace_stamp,connection_mode,expected_hash,open_ended,auto_connections) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)")
            .bind(id).bind(url).bind(name).bind(dest.to_str().context("Invalid path")?).bind(part.to_str().context("Invalid path")?).bind(p.length).bind(range).bind(&p.etag).bind(&p.modified).bind(threads).bind(budget).bind(now()).bind(now()).bind(category).bind(original_stamp).bind(mode).bind(hash).bind(p.open_ended).bind(adaptive).execute(&mut *tx).await?;
        let size = p.length.unwrap_or(i64::MAX);
        if let Some(part) = package_part {
            sqlx::query("UPDATE package_parts SET download_id=?, error=NULL WHERE id=?")
                .bind(id)
                .bind(part)
                .execute(&mut *tx)
                .await?;
        }
        let count = if range {
            threads.min((size / 65536).max(1))
        } else {
            1
        };
        for i in 0..count {
            let a = (size as i128 * i as i128 / count as i128) as i64;
            let b = (size as i128 * (i + 1) as i128 / count as i128) as i64;
            if b > a {
                sqlx::query(
                    "INSERT INTO chunks(download_id,start_byte,next_byte,end_byte) VALUES(?,?,?,?)",
                )
                .bind(id)
                .bind(a)
                .bind(a)
                .bind(b)
                .execute(&mut *tx)
                .await?;
            }
        }
        let f = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&part)
            .await?;
        let init = async {
            if let Some(size) = p.length {
                f.set_len(size as u64).await?
            }
            f.sync_all().await?;
            tx.commit().await?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        drop(f);
        if let Err(e) = init {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(e);
        }
        if let Some(old_id) = replacement.and_then(|r| r.target_id) {
            self.sessions.lock().await.remove(&old_id);
            session_store::forget(replaced_credential).await;
        }
        if let Some(old) = old_part {
            if let Err(error) = tokio::fs::remove_file(old).await {
                if error.kind() != std::io::ErrorKind::NotFound {
                    (self.notice)("The previous partial file could not be cleaned up.")
                }
            }
        }
        self.sessions.lock().await.insert(id, session);
        Ok(id)
    }
    pub(crate) async fn advertised_size(&self, raw: &str) -> Option<u64> {
        let url = http::parse_url(raw).ok()?;
        let response = http::request(&self.client, reqwest::Method::HEAD, &url, &Session::default(), None, None).await.ok()?;
        let headers = response.headers();
        if response.status() != reqwest::StatusCode::OK ||
            crate::resolvers::is_html(headers.get("content-type").and_then(|h| h.to_str().ok())) {
            return None;
        }
        headers.get("content-length")?.to_str().ok()?.parse().ok()
    }
    pub(crate) async fn head_is_html(&self, raw: &str) -> bool {
        let Ok(url) = http::parse_url(raw) else {
            return false;
        };
        let Ok(response) = http::request(&self.client, reqwest::Method::HEAD, &url, &Session::default(), None, None).await else {
            return false;
        };
        crate::resolvers::is_html(response.headers().get("content-type").and_then(|h| h.to_str().ok()))
    }
    pub async fn refresh(&self, id: i64, new_url: &str, session: Session) -> Result<()> {
        let probe = self.probe(new_url, &session).await?;
        self.refresh_prepared(id, new_url, session, probe).await
    }

    pub(crate) async fn refresh_prepared(&self, id: i64, new_url: &str, session: Session, p: Probe) -> Result<()> {
        self.refresh_prepared_source(id,new_url,new_url,session,p).await
    }
    pub(crate) async fn refresh_prepared_source(&self,id:i64,new_url:&str,entered:&str,session:Session,p:Probe)->Result<()> {
        ensure!(
            !self.live.lock().await.contains_key(&id),
            "Pause the transfer before refreshing its link"
        );
        let (len,etag,modified,done,status,original):(Option<i64>,Option<String>,Option<String>,i64,String,String)=sqlx::query_as("SELECT total_bytes,etag,last_modified,(SELECT COALESCE(SUM(next_byte-start_byte),0) FROM chunks WHERE download_id=d.id),status,source_url FROM downloads d WHERE id=?").bind(id).fetch_one(&self.db).await?;
        ensure!(
            !matches!(status.as_str(), "completed" | "deleted_threat"),
            "This transfer has finished"
        );
        ensure!(
            len == p.length,
            "File length changed; the existing partial file was preserved"
        );
        let pinned:Option<String>=sqlx::query_scalar("SELECT expected_hash FROM downloads WHERE id=? AND connection_mode='sha256' AND length(expected_hash)=64").bind(id).fetch_optional(&self.db).await?;
        let pinned_hash = pinned.is_some();
        if let (Some(saved), Some(current)) = (pinned.as_deref(), p.repr_sha256.as_deref()) {
            ensure!(
                saved.eq_ignore_ascii_case(current),
                "File checksum changed. The partial file was preserved."
            );
        }
        ensure!(done==0 || p.ranges,"New URL cannot resume the existing partial file");
        if done > 0 && !pinned_hash {
            let before = http::parse_url(&original)?;
            let after = http::parse_url(new_url)?;
            let same_resource = before.origin() == after.origin() && before.path() == after.path();
            ensure!(
                etag.as_deref()
                    .filter(|v| !v.starts_with("W/"))
                    .map_or_else(
                        || same_resource && modified.is_some() && modified == p.modified,
                        |s| p.etag.as_deref() == Some(s)
                    )
                    && p.ranges,
                "Remote file changed or cannot resume; the existing partial file was preserved"
            )
        }
        let was_ranged: bool =
            sqlx::query_scalar("SELECT accepts_ranges FROM downloads WHERE id=?")
                .bind(id)
                .fetch_one(&self.db)
                .await?;
        ensure!(
            !was_ranged || (p.ranges && (p.validator().is_some() || pinned_hash)),
            "New URL cannot serve verified byte ranges"
        );
        // A newly verified link can split the unrequested suffix of an older single stream.
        // The checks above protect all previously written bytes.
        let mode = if pinned_hash {
            "sha256"
        } else if p.ranges && p.validator().is_some() {
            "verified"
        } else if p.ranges {
            "unversioned"
        } else {
            "single"
        };
        let old_key:Option<String>=sqlx::query_scalar("SELECT credential FROM refreshed_sources WHERE download_id=?").bind(id).fetch_optional(&self.db).await?.flatten();
        let credential=session_store::save(&self.db,&session).await?;
        let change:Result<()>=async {
        let mut tx=self.db.begin().await?;
        sqlx::query("UPDATE downloads SET source_url=?,etag=?,last_modified=?,connection_mode=?,accepts_ranges=?,open_ended=?,error=NULL,status='paused' WHERE id=?").bind(new_url).bind(p.etag).bind(p.modified).bind(mode).bind(matches!(mode,"verified"|"sha256")).bind(p.open_ended).bind(id).execute(&mut *tx).await?;
        sqlx::query("INSERT OR REPLACE INTO refreshed_sources VALUES (?,?,?)").bind(id).bind(entered).bind(&credential).execute(&mut *tx).await?;
        sqlx::query("UPDATE package_parts SET url=?,error=NULL,size=? WHERE download_id=?").bind(entered).bind(p.length).bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(()) }.await;
        if let Err(error)=change {session_store::forget(credential).await;return Err(error);}
        session_store::forget(old_key).await;
        self.sessions.lock().await.insert(id, session);
        Ok(())
    }
    pub async fn start(&self, id: i64) -> Result<()> {
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut live = self.live.lock().await;
            if live.contains_key(&id) {
                return Ok(());
            }
            live.insert(id, stop.clone());
        }
        let setup: Result<(Task, std::fs::File)> = async {
            #[allow(clippy::type_complexity)]
            let (
                url,
                etag,
                modified,
                length,
                ranged,
                open_ended,
                threads,
                part,
                dest,
                status,
                replace_stamp,
                mismatch,
                written,
                adaptive,
                package_part,
            ): (
                String,
                Option<String>,
                Option<String>,
                Option<i64>,
                bool,
                bool,
                i64,
                String,
                String,
                String,
                Option<String>,
                bool,
                i64,
                bool,
                bool,
            ) = sqlx::query_as(
                "SELECT d.source_url,d.etag,d.last_modified,d.total_bytes,d.accepts_ranges,d.open_ended,d.connections,d.part_path,d.destination_path,d.status,d.replace_stamp,COALESCE(d.error LIKE 'Integrity mismatch.%',0),COALESCE((SELECT SUM(next_byte-start_byte) FROM chunks WHERE download_id=d.id),0),d.auto_connections,EXISTS(SELECT 1 FROM package_parts WHERE download_id=d.id) FROM downloads d WHERE d.id=?",
            )
            .bind(id)
            .fetch_one(&self.db)
            .await?;
            ensure!(
                !matches!(status.as_str(), "completed" | "deleted_threat"),
                "This transfer has finished"
            );
            let part = PathBuf::from(part);
            let dest = PathBuf::from(dest);
            ensure!(
                disk::stamp(&dest)? == replace_stamp,
                "Destination changed. Review the existing file before replacing it."
            );
            let f = std::fs::OpenOptions::new()
                .write(true)
                .open(&part)
                .context("Partial file is missing or unavailable")?;
            if let Some(n) = length {
                ensure!(
                    f.metadata()?.len() == n as u64,
                    "Partial file length changed"
                )
            }
            if let Some(length) = length {
                let written = if ranged && !mismatch { written } else { 0 };
                let needed = disk::additional_bytes(length as u64, written.max(0) as u64, &f);
                crate::space::check(dest.parent().context("Missing save folder")?, Some(needed))
                    .await?;
            }
            let cached_session = self.sessions.lock().await.get(&id).cloned();
            let session = match cached_session {
                Some(s) => s,
                None => session_store::load(&self.db, id).await?,
            };
            let t = Task {
                package_part,
                adaptive,
                stats: Arc::new(telemetry::Metrics::new(threads as usize)),
                id,
                url: http::parse_url(&url)?,
                session,
                length,
                ranged,
                open_ended,
                validator: etag.filter(|v| !v.starts_with("W/")).or(modified),
                threads,
                replace_stamp,
                part,
                dest,
            };
            if stop.load(Ordering::SeqCst) {
                return Ok((t, f));
            }
            {
                let _gate = self.gate.lock().await;
                if !ranged || mismatch {
                    sqlx::query("UPDATE chunks SET next_byte=start_byte WHERE download_id=?")
                        .bind(id)
                        .execute(&self.db)
                        .await?;
                    if length.is_none() {
                        f.set_len(0)?
                    }
                    sqlx::query("UPDATE downloads SET status='active',error=NULL WHERE id=?")
                        .bind(id)
                        .execute(&self.db)
                        .await?;
                } else {
                    sqlx::query("UPDATE downloads SET status='active',error=NULL WHERE id=?")
                        .bind(id)
                        .execute(&self.checkpoints)
                        .await?;
                }
            }
            Ok((t, f))
        }
        .await;
        let (t, f) = match setup {
            Ok(pair) => pair,
            Err(err) => {
                self.live.lock().await.remove(&id);
                return Err(err);
            }
        };
        if stop.load(Ordering::SeqCst) {
            self.live.lock().await.remove(&id);
            return Ok(());
        }
        self.queue_power.lock().unwrap().started();
        let e = self.clone();
        tokio::spawn(async move {
            let result = e.run(t, Arc::new(f), stop).await;
            let (status, error) = match result {
                Ok(s) => (s, None),
                Err(e) => ("failed", Some(format!("{e:#}"))),
            };
            let removed_credential = {
                let _gate = e.gate.lock().await;
                if let Err(err) =
                    sqlx::query("UPDATE downloads SET status=?,error=?,updated_ms=? WHERE id=?")
                        .bind(status)
                        .bind(error)
                        .bind(now())
                        .bind(id)
                        .execute(&e.db)
                        .await
                {
                    eprintln!("Could not persist final transfer state: {err}")
                }
                if status == "completed" {
                    sqlx::query_scalar::<_, Option<String>>(
                        "DELETE FROM refreshed_sources WHERE download_id=? RETURNING credential",
                    )
                    .bind(id)
                    .fetch_optional(&e.db)
                    .await
                    .ok()
                    .flatten()
                    .flatten()
                } else {
                    None
                }
            };
            if status == "completed" {
                e.sessions.lock().await.remove(&id);
                session_store::forget(removed_credential).await;
            }
            {
                let mut live=e.live.lock().await;
                live.remove(&id);
                e.queue_power.lock().unwrap().ended(status=="completed", live.is_empty());
            }
            e.package_ready.notify_one();
            if status == "completed" { e.completion_ready.notify_one(); }
            if status == "quota_paused" {
                (e.notice)("Data limit reached. Transfer paused.")
            }
        });
        Ok(())
    }
    pub async fn pause(&self, id: i64) {
        self.queue_power.lock().unwrap().reset();
        if let Some(stop) = self.live.lock().await.get(&id) {
            stop.store(true, Ordering::SeqCst)
        }
        while self.live.lock().await.contains_key(&id) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    pub async fn drain(&self) -> Vec<i64> {
        let ids = {
            let live = self.live.lock().await;
            for s in live.values() {
                s.store(true, Ordering::SeqCst)
            }
            live.keys().copied().collect::<Vec<_>>()
        };
        for id in &ids {
            self.pause(*id).await;
        }
        ids
    }
    pub async fn resume_ids(&self, ids: Vec<i64>) -> Result<()> {
        let mut first_error = None;
        for id in ids {
            let released = sqlx::query("UPDATE downloads SET status='queued' WHERE id=? AND status='quota_paused' AND EXISTS(SELECT 1 FROM package_parts WHERE download_id=?)")
                .bind(id).bind(id).execute(&self.db).await?.rows_affected();
            if released > 0 {
                continue;
            }
            let state: String = sqlx::query_scalar("SELECT status FROM downloads WHERE id=?")
                .bind(id)
                .fetch_one(&self.db)
                .await?;
            if state != "completed" {
                if let Err(err) = self.start(id).await {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
    pub async fn adjust(
        &self,
        policy: Option<quota::Policy>,
        reset: bool,
        top_up: Option<i64>,
        lift: bool,
    ) -> Result<()> {
        ensure!(top_up.is_none_or(|n| n > 0), "Top-up must be positive");
        let mut jobs = self.drain().await;
        let result = async {
            if let Some(p) = policy {
                self.set_policy(&p, reset).await?;
                self.bypass.store(false, Ordering::SeqCst)
            }
            if let Some(n) = top_up {
                sqlx::query("UPDATE quota_policy SET limit_bytes=limit_bytes+?")
                    .bind(n)
                    .execute(&self.db)
                    .await?;
            }
            if lift {
                self.bypass.store(true, Ordering::SeqCst)
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        if result.is_ok() {
            jobs.extend(
                sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM downloads WHERE status='quota_paused'",
                )
                .fetch_all(&self.db)
                .await?,
            );
        }
        self.resume_ids(jobs).await?;
        result
    }
}
