use crate::engine::Engine;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
};
use tauri::State;
use tokio::sync::Semaphore;

pub struct HostPool {
    pub semaphore: Arc<Semaphore>,
    pub capacity: usize,
    active_jobs: AtomicUsize,
}

pub struct HostJobGuard(Arc<HostPool>);

impl Drop for HostJobGuard {
    fn drop(&mut self) {
        self.0.active_jobs.fetch_sub(1, Ordering::AcqRel);
    }
}

impl HostPool {
    fn new(capacity: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(capacity)),
            capacity,
            active_jobs: AtomicUsize::new(0),
        }
    }

    pub fn register_job(self: &Arc<Self>) -> HostJobGuard {
        self.active_jobs.fetch_add(1, Ordering::AcqRel);
        HostJobGuard(self.clone())
    }

    pub fn active_jobs(&self) -> usize {
        self.active_jobs.load(Ordering::Acquire).max(1)
    }

    pub fn fair_share(&self) -> usize {
        (self.capacity / self.active_jobs()).max(1)
    }

    #[cfg(test)]
    pub fn available_permits(&self) -> usize {
        self.semaphore.available_permits()
    }

    #[cfg(test)]
    pub async fn acquire_owned(
        &self,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, tokio::sync::AcquireError> {
        self.semaphore.clone().acquire_owned().await
    }
}

#[derive(Default)]
pub struct Hosts(Mutex<HashMap<String, Weak<HostPool>>>);

impl Hosts {
    pub async fn pool(&self, db: &sqlx::SqlitePool, host: &str) -> anyhow::Result<Arc<HostPool>> {
        let rules: Vec<(String, usize)> = read(db).await?;
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let matched = |domain: &str| {
            host == domain || host.strip_suffix(domain).is_some_and(|p| p.ends_with('.'))
        };
        let known = [
            "fuckingfast.co",
            "fuckingfast.net",
            "datanodes.to",
            "filekeeper.net",
            "pixeldrain.com",
            "mediafire.com",
            "gofile.io",
            "dropbox.com",
        ];
        let (key, count) = rules
            .iter()
            .filter(|(d, _)| matched(d))
            .max_by_key(|(d, _)| d.len())
            .map(|(d, n)| (d.as_str(), *n))
            .unwrap_or_else(|| {
                (
                    known.into_iter().find(|d| matched(d)).unwrap_or(&host),
                    rules.iter().find(|(d, _)| d == "*").map_or(32, |r| r.1),
                )
            });
        let mut pools = self.0.lock().unwrap();
        pools.retain(|_, pool| pool.strong_count() > 0);
        if let Some(pool) = pools.get(key).and_then(Weak::upgrade) {
            return Ok(pool);
        }
        let pool = Arc::new(HostPool::new(count));
        pools.insert(key.into(), Arc::downgrade(&pool));
        Ok(pool)
    }
    pub fn invalidate(&self) {
        self.0.lock().unwrap().clear();
    }
}
async fn read(db: &sqlx::SqlitePool) -> Result<Vec<(String, usize)>, sqlx::Error> {
    Ok(
        sqlx::query_as::<_, (String, i64)>(
            "SELECT domain,maximum FROM host_limits ORDER BY domain",
        )
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|(d, n)| (d, n as usize))
        .collect(),
    )
}
#[tauri::command]
pub async fn host_rules(e: State<'_, Engine>) -> Result<Vec<(String, usize)>, String> {
    read(&e.db).await.map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn set_host_rule(
    e: State<'_, Engine>,
    domain: String,
    maximum: Option<u8>,
) -> Result<(), String> {
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if domain != "*"
        && (domain.is_empty()
            || domain.len() > 253
            || !domain.split('.').all(|l| {
                !l.is_empty()
                    && l.len() <= 63
                    && !l.starts_with('-')
                    && !l.ends_with('-')
                    && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }))
    {
        return Err("Enter a domain name.".into());
    }
    let res = match maximum {
        Some(n @ 1..=64)=>sqlx::query("INSERT INTO host_limits VALUES (?,?) ON CONFLICT(domain) DO UPDATE SET maximum=excluded.maximum").bind(domain).bind(n as i64).execute(&e.db).await,
        None if domain!="*"=>sqlx::query("DELETE FROM host_limits WHERE domain=?").bind(domain).execute(&e.db).await,
        _=>return Err("Choose between 1 and 64 connections.".into())
    }.map(|_|()).map_err(|e|e.to_string());
    if res.is_ok() {
        e.hosts.invalidate();
    }
    res
}
