use crate::{
    engine::Engine,
    resolvers,
};
use anyhow::{anyhow, ensure, Context, Result};
use futures_util::{stream, StreamExt};
use regex::Regex;
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use tauri::{Manager, State};
use tauri_plugin_opener::OpenerExt;

const CONCURRENT_PARTS: i64 = 3;
const MAX_BATCH: usize = 500;

#[derive(Default)]
pub struct PackageRates(Mutex<HashMap<i64, RateSample>>);

struct RateSample {
    elapsed: u64,
    received: u64,
    bps: f64,
    observed: Instant,
}

impl PackageRates {
    pub fn observe(&self, id: i64, elapsed: u64, received: u64) {
        let Ok(mut samples) = self.0.lock() else {
            return;
        };
        let now = Instant::now();
        samples.retain(|_, sample| now.duration_since(sample.observed) < Duration::from_secs(3));
        let bps = samples
            .get(&id)
            .filter(|s| s.elapsed < elapsed && s.received <= received)
            .map_or(0., |s| {
                (received - s.received) as f64 * 1000. / (elapsed - s.elapsed) as f64
            });
        samples.insert(
            id,
            RateSample {
                elapsed,
                received,
                bps,
                observed: now,
            },
        );
    }

    fn sum(&self, parts: &[PartItem]) -> f64 {
        let Ok(samples) = self.0.lock() else {
            return 0.;
        };
        parts
            .iter()
            .filter(|part| part.status == "active")
            .filter_map(|part| samples.get(&part.download_id?))
            .filter(|sample| sample.observed.elapsed() < Duration::from_secs(2))
            .map(|sample| sample.bps)
            .sum()
    }
}
static LINKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)https?://[^\s<>"`•]+"#).unwrap());
static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(.+?)(?:\.part([0-9]+)\.rar|\.r([0-9]{2,})|\.(?:7z|zip|rar)\.([0-9]{3,})|\.z([0-9]{2,})|\.([0-9]{3,}))$"
).unwrap()
});
static SITE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:\s*[-_]{2,}\s*[a-z0-9-]+\.(?:com|org|net|site|to|io)\s*[-_]{0,})+$")
        .unwrap()
});

static MARKDOWN_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]\r\n]*\]\((https?://[^\s)]+)\)").unwrap());

fn extract(text: &str) -> Vec<String> {
    let text = MARKDOWN_LINK.replace_all(text, "$1");
    let mut seen = HashSet::new();
    LINKS
        .find_iter(&text)
        .filter_map(|m| {
            let raw = m.as_str().trim_end_matches([',', ';']);
            let raw = if raw.ends_with(')') && raw.matches(')').count() > raw.matches('(').count() {
                raw.strip_suffix(')').unwrap()
            } else {
                raw
            };
            let url = crate::engine::http::parse_url(raw).ok()?;
            seen.insert(url.to_string()).then(|| url.to_string())
        })
        .collect()
}

fn multipart(name: &str) -> Option<(String, i64)> {
    let caps = SUFFIX.captures(name)?;
    let index = (2..=6)
        .find_map(|i| caps.get(i))?
        .as_str()
        .parse::<i64>()
        .ok()?;
    let base = SITE_TAG.replace_all(caps.get(1)?.as_str(), "");
    let clean = base.replace('_', " ");
    let clean = clean
        .trim_matches([' ', '-', '.'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!clean.is_empty()).then_some((clean, index))
}

fn candidate(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw).ok()?;
    let decode = |s: &str| {
        percent_encoding::percent_decode_str(s)
            .decode_utf8_lossy()
            .into_owned()
    };
    let fragment = url.fragment().map(decode).filter(|s| {
        crate::engine::valid_name(s) && s.rsplit_once('.').is_some_and(|(_, ext)| !ext.is_empty())
    });
    fragment.or_else(|| url.path_segments()?.next_back().map(decode))
}

struct Candidate {
    url: String,
    name: String,
}
struct Group {
    name: String,
    parts: BTreeMap<i64, Candidate>,
    unnamed: bool,
}
struct Plan {
    groups: Vec<Group>,
    singles: Vec<String>,
}

fn plan(text: &str) -> Result<Plan> {
    let urls = extract(text);
    ensure!(
        !urls.is_empty() && urls.len() <= MAX_BATCH,
        "Paste between 1 and {MAX_BATCH} distinct HTTP(S) links."
    );
    let mut groups = BTreeMap::<String, Group>::new();
    let mut singles = Vec::new();
    let mut unnamed = BTreeMap::new();
    for url in urls {
        let name = candidate(&url).unwrap_or_default();
        let item = Candidate { url, name };
        if let Some((name, index)) =
            multipart(&item.name).filter(|_| crate::engine::valid_name(&item.name))
        {
            let group = groups.entry(name.to_lowercase()).or_insert_with(|| Group {
                name,
                parts: BTreeMap::new(),
                unnamed: false,
            });
            ensure!(
                !group.parts.contains_key(&index),
                "Multiple links claim part {index} of {}.",
                group.name
            );
            group.parts.insert(index, item);
        } else if !resolvers::is_landing_link(&item.url) && item.name.contains('.') {
            singles.push(item.url);
        } else {
            unnamed.insert(unnamed.len() as i64 + 1, Candidate { name: String::new(), ..item });
        }
    }
    let mut grouped = Vec::new();
    for group in groups.into_values() {
        if group.parts.len() >= 2 || group.parts.values().any(|part| resolvers::is_landing_link(&part.url)) {
            grouped.push(group);
        } else {
            singles.extend(group.parts.into_values().map(|part| part.url));
        }
    }
    if !unnamed.is_empty() {
        grouped.push(Group { name: "Pasted links".into(), parts: unnamed, unnamed: true });
    }
    Ok(Plan { groups: grouped, singles })
}

#[derive(Serialize)]
pub struct Preview {
    packages: Vec<(String, usize)>,
    singles: usize,
}

#[tauri::command]
pub async fn preview_batch_urls(text: String) -> Result<Preview, String> {
    let plan = plan(&text).map_err(report)?;
    Ok(Preview {
        packages: plan
            .groups
            .into_iter()
            .map(|g| (g.name, g.parts.len()))
            .collect(),
        singles: plan.singles.len(),
    })
}

fn report(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn known_bytes<'a>(urls: impl Iterator<Item = &'a String>, sizes: &HashMap<String, u64>) -> Result<u64, String> {
    urls.filter_map(|url| sizes.get(url)).try_fold(0u64, |sum, bytes|
        sum.checked_add(*bytes).ok_or_else(|| "Batch size is too large.".to_owned()))
}

async fn batch_sizes(engine: &Engine, plan: &Plan) -> HashMap<String, u64> {
    measure_part_sizes(engine, plan.singles.iter().chain(plan.groups.iter()
        .flat_map(|group| group.parts.values().map(|part| &part.url))).cloned().collect()).await
}

async fn measure_part_sizes(engine: &Engine, urls: Vec<String>) -> HashMap<String, u64> {
    let engine = engine.clone();
    let mut requests = stream::iter(urls).map(move |url| {
        let engine = engine.clone();
        async move {
            let size = tokio::time::timeout(Duration::from_secs(4), async {
                if !resolvers::is_landing_link(&url) {
                    if let Some(bytes) = engine.advertised_size(&url).await {
                        return Some(bytes);
                    }
                }
                let (_, probe, _) = resolvers::resolve(&engine, &url).await.ok()?;
                probe.length.and_then(|bytes| u64::try_from(bytes).ok())
            }).await.ok().flatten();
            (url, size)
        }
    }).buffer_unordered(4);
    let mut sizes = HashMap::new();
    // Keep confirmation bounded. The scheduler rechecks sizes when opening each part.
    let _ = tokio::time::timeout(Duration::from_secs(8), async {
        while let Some((url, bytes)) = requests.next().await {
            if let Some(bytes) = bytes { sizes.insert(url, bytes); }
        }
    }).await;
    sizes
}

async fn measure_unlinked_parts(engine: &Engine, package: i64) -> Result<()> {
    let urls: Vec<String> = sqlx::query_scalar(
        "SELECT url FROM package_parts WHERE package_id=? AND download_id IS NULL AND size IS NULL",
    ).bind(package).fetch_all(&engine.db).await?;
    if urls.is_empty() {
        return Ok(());
    }
    for (url, size) in measure_part_sizes(engine, urls).await {
        if let Ok(size) = i64::try_from(size) {
            sqlx::query("UPDATE package_parts SET size=? WHERE package_id=? AND url=? AND download_id IS NULL AND size IS NULL")
                .bind(size).bind(package).bind(url).execute(&engine.db).await?;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn add_batch_urls(
    app: tauri::AppHandle,
    e: State<'_, Engine>,
    text: String,
    create_subfolder: bool,
    auto_extract: bool,
) -> Result<Option<String>, String> {
    let plan = plan(&text).map_err(report)?;
    let root = app
        .path()
        .download_dir()
        .map_err(report)?
        .join("SignalField");
    let sizes = batch_sizes(&e, &plan).await;
    let mut space_needed = Vec::new();
    if !plan.singles.is_empty() {
        space_needed.push((root.clone(), known_bytes(plan.singles.iter(), &sizes)?));
    }
    let mut tx = e.db.begin().await.map_err(report)?;
    for group in plan.groups {
        let folder_name: String = group
            .name
            .chars()
            .map(|c| {
                if "<>:\"/\\|?*".contains(c) || c.is_control() {
                    '-'
                } else {
                    c
                }
            })
            .take(100)
            .collect();
        let folder_name = folder_name.trim_matches(['.', ' ']);
        let mut folder = if create_subfolder {
            root.join(if crate::engine::valid_name(folder_name) {
                folder_name.to_owned()
            } else {
                format!("Package {folder_name}")
            })
        } else {
            root.clone()
        };
        let id: i64 = sqlx::query_scalar("INSERT INTO download_packages(display_name,save_dir,mode,auto_extract) VALUES(?,?,'running',?) RETURNING id")
            .bind(group.name).bind(folder.to_string_lossy().as_ref()).bind(auto_extract).fetch_one(&mut *tx).await.map_err(report)?;
        if create_subfolder && group.unnamed {
            folder = root.join(format!("Pasted links {id}"));
            sqlx::query("UPDATE download_packages SET save_dir=? WHERE id=?")
                .bind(folder.to_string_lossy().as_ref()).bind(id).execute(&mut *tx).await.map_err(report)?;
        }
        space_needed.push((folder, known_bytes(group.parts.values().map(|part| &part.url), &sizes)?));
        for (index, part) in group.parts {
            sqlx::query(
                "INSERT INTO package_parts(package_id,part_index,name,url,size) VALUES(?,?,?,?,?)",
            )
            .bind(id)
            .bind(index)
            .bind(part.name)
            .bind(&part.url)
            .bind(sizes.get(&part.url).and_then(|bytes| i64::try_from(*bytes).ok()))
            .execute(&mut *tx)
            .await
            .map_err(report)?;
        }
    }
    crate::space::check_batch(space_needed).await.map_err(report)?;
    tx.commit().await.map_err(report)?;
    e.package_ready.notify_one();
    let mut errors = Vec::new();
    for url in plan.singles {
        if let Err(error) = crate::commands::start_download(
            app.clone(),
            app.state(),
            url,
            None,
            Some(false),
            8,
            None,
        )
        .await
        {
            errors.push(error);
        }
    }
    if errors.is_empty() {
        Ok(None)
    } else {
        Ok(Some(format!(
            "Some individual downloads need attention. {}",
            errors.join(" ")
        )))
    }
}

#[derive(Serialize, sqlx::FromRow)]
pub struct PartItem {
    id: i64,
    download_id: Option<i64>,
    name: String,
    size: Option<i64>,
    downloaded: i64,
    status: String,
    error: Option<String>,
}
#[derive(Serialize)]
pub struct DownloadPackage {
    package_id: i64,
    created_ms: i64,
    updated_ms: i64,
    queue_hidden: bool,
    display_name: String,
    save_dir: String,
    parts: Vec<PartItem>,
    total_bytes: Option<i64>,
    downloaded_bytes: i64,
    aggregate_speed_bps: f64,
    status: &'static str,
    extraction_notice: Option<String>,
}
pub async fn snapshot(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    rates: &PackageRates,
) -> Result<Vec<DownloadPackage>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(i64, String, String, String, bool, String, Option<String>, bool, i64, i64)> = sqlx::query_as(
        "SELECT g.id,g.display_name,g.save_dir,g.mode,g.auto_extract,g.extraction_state,g.extraction_notice,g.queue_hidden,g.created_ms,MAX(g.created_ms,COALESCE((SELECT MAX(d.updated_ms) FROM package_parts p JOIN downloads d ON d.id=p.download_id WHERE p.package_id=g.id),0)) FROM download_packages g ORDER BY g.id DESC",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut packages = Vec::with_capacity(rows.len());
    for (package_id, display_name, save_dir, mode, auto_extract, extraction_state, extraction_notice, queue_hidden, created_ms, updated_ms) in rows {
        let parts: Vec<PartItem> = sqlx::query_as("SELECT p.id,p.download_id,COALESCE(NULLIF(p.name,''),d.display_name,'Link '||p.part_index) AS name,COALESCE(d.total_bytes,p.size) AS size,COALESCE((SELECT SUM(next_byte-start_byte) FROM chunks WHERE download_id=d.id),0) AS downloaded,CASE WHEN p.error IS NOT NULL THEN 'failed' ELSE COALESCE(d.status,'queued') END AS status,COALESCE(p.error,d.error) AS error FROM package_parts p LEFT JOIN downloads d ON d.id=p.download_id WHERE package_id=? ORDER BY part_index").bind(package_id).fetch_all(&mut **tx).await?;
        let status = if mode == "canceling" {
            "error"
        } else if parts.iter().all(|p| p.status == "completed") && auto_extract
            && matches!(extraction_state.as_str(), "pending" | "extracting") {
            "extracting"
        } else if parts.iter().all(|p| p.status == "completed") {
            "completed"
        } else if mode == "paused" {
            "paused"
        } else if parts
            .iter()
            .any(|p| matches!(p.status.as_str(), "active" | "verifying" | "probing"))
        {
            "downloading"
        } else if parts
            .iter()
            .any(|p| matches!(p.status.as_str(), "failed" | "deleted_threat"))
        {
            "error"
        } else if parts.iter().any(|p| p.status == "quota_paused") {
            "paused"
        } else {
            "queued"
        };
        packages.push(DownloadPackage {
            package_id,
            created_ms, updated_ms,
            queue_hidden,
            display_name,
            save_dir,
            total_bytes: parts.iter().map(|p| p.size).sum(),
            downloaded_bytes: parts.iter().map(|p| p.downloaded).sum(),
            aggregate_speed_bps: rates.sum(&parts),
            extraction_notice,
            parts,
            status,
        });
    }
    Ok(packages)
}

pub async fn schedule(app: tauri::AppHandle, engine: Engine) {
    use tauri::Emitter;
    if let Err(error) = sqlx::query("UPDATE download_packages SET extraction_state='notice',extraction_notice='Extraction was interrupted. The downloaded parts are still in the folder.' WHERE extraction_state='extracting'").execute(&engine.db).await {
        eprintln!("Package extraction recovery: {error}");
    }
    loop {
        if let Err(error) = start_extraction(&engine).await { eprintln!("Package extraction scheduler: {error}"); }
        if let Err(error) = advance(&engine).await {
            eprintln!("Package scheduler: {error}");
        }
        if !app.webview_windows().is_empty() {
            let _ = app.emit("dashboard-changed", ());
        }
        // Wake immediately on queue changes. A slow reconciliation covers external DB changes.
        let _ = tokio::time::timeout(Duration::from_secs(60), engine.package_ready.notified()).await;
    }
}

async fn start_extraction(engine: &Engine) -> Result<()> {
    let _control = engine.control.lock().await;
    let next: Option<(i64, String)> = sqlx::query_as("UPDATE download_packages SET extraction_state='extracting' WHERE id=(SELECT g.id FROM download_packages g WHERE g.mode<>'canceling' AND g.auto_extract=1 AND g.extraction_state='pending' AND EXISTS(SELECT 1 FROM package_parts WHERE package_id=g.id) AND NOT EXISTS(SELECT 1 FROM package_parts p LEFT JOIN downloads d ON d.id=p.download_id WHERE p.package_id=g.id AND d.status IS NOT 'completed') AND NOT EXISTS(SELECT 1 FROM download_packages WHERE extraction_state='extracting') ORDER BY g.id LIMIT 1) RETURNING id,save_dir").fetch_optional(&engine.db).await?;
    if let Some((id, folder)) = next {
        let db = engine.db.clone();
        let ready = engine.package_ready.clone();
        let completed = engine.completion_ready.clone();
        tokio::spawn(async move {
            let result = async {
                let paths: Vec<String> = sqlx::query_scalar("SELECT d.destination_path FROM package_parts p JOIN downloads d ON d.id=p.download_id WHERE p.package_id=? ORDER BY p.part_index").bind(id).fetch_all(&db).await?;
                let first = paths.iter().map(Path::new).find(|path| {
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
                    name.ends_with(".001") || (name.ends_with(".rar") && multipart(&name).is_some_and(|(_, n)| n == 1))
                }).context("No first archive volume was found. The downloaded parts are still in the folder.")?;
                extract_package(first, Path::new(&folder)).await
            }.await;
            if let Err(error) = sqlx::query("UPDATE download_packages SET extraction_state=?,extraction_notice=? WHERE id=?")
                .bind(if result.is_ok() { "done" } else { "notice" })
                .bind(result.err().map(report)).bind(id).execute(&db).await {
                eprintln!("Could not save package extraction result: {error}");
            }
            ready.notify_one();
            completed.notify_one();
        });
    }
    Ok(())
}

#[cfg(windows)]
async fn extract_package(first: &Path, folder: &Path) -> Result<()> {
    use std::{ffi::OsString, path::PathBuf, process::Stdio};
    let root = std::env::var_os("ProgramFiles").map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let seven = std::env::var_os("PATH").into_iter().flat_map(|paths| {
        std::env::split_paths(&paths).filter(|dir| dir.is_absolute()).collect::<Vec<_>>()
    }).map(|dir| dir.join("7z.exe")).chain([root.join("7-Zip/7z.exe")]).find(|file| file.is_file());
    let mut command = if let Some(seven) = seven {
        let mut output = OsString::from("-o");
        output.push(folder);
        let mut cmd = tokio::process::Command::new(seven);
        cmd.args(["x", "-aos", "-y"]).arg(output).arg("--").arg(first);
        cmd
    } else {
        let rar = ["UnRAR.exe", "WinRAR.exe"].into_iter().map(|name| root.join("WinRAR").join(name)).find(|file| file.is_file())
            .context("Install 7-Zip or WinRAR to auto-extract. The downloaded parts are still in the folder.")?;
        let mut output = folder.as_os_str().to_os_string();
        output.push("\\");
        let mut cmd = tokio::process::Command::new(rar);
        cmd.args(["x", "-o-", "-p-", "-y"]).arg(first).arg(output);
        cmd
    };
    let status = command.creation_flags(0x08000000).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .status().await.context("Could not start the archive tool")?;
    ensure!(status.success(), "Extraction failed ({status}). The downloaded parts are still in the folder.");
    Ok(())
}

#[cfg(not(windows))]
async fn extract_package(_: &Path, _: &Path) -> Result<()> {
    anyhow::bail!("Package auto-extraction currently requires Windows. The downloaded parts are still in the folder.")
}

#[derive(sqlx::FromRow)]
struct PartSpace {
    folder: String,
    part_path: Option<String>,
    size: i64,
    written: i64,
}

async fn check_remaining_space(engine: &Engine, package: i64) -> Result<()> {
    let parts: Vec<PartSpace> = sqlx::query_as(
        "SELECT g.save_dir AS folder, d.part_path, COALESCE(d.total_bytes,p.size) AS size,
                CASE WHEN d.accepts_ranges AND COALESCE(d.error NOT LIKE 'Integrity mismatch.%',1)
                     THEN COALESCE((SELECT SUM(next_byte-start_byte) FROM chunks WHERE download_id=d.id),0)
                     ELSE 0 END AS written
         FROM package_parts p JOIN download_packages g ON g.id=p.package_id
         LEFT JOIN downloads d ON d.id=p.download_id
         WHERE p.package_id=? AND COALESCE(d.total_bytes,p.size)>0
           AND COALESCE(d.status,'queued') NOT IN ('completed','deleted_threat')",
    ).bind(package).fetch_all(&engine.db).await?;
    let mut folders = HashMap::<String, u64>::new();
    for part in parts {
        let length = part.size as u64;
        let bytes = if let Some(path) = part.part_path {
            crate::engine::disk::additional_bytes_at(length, part.written.max(0) as u64, path.into()).await
        } else {
            length
        };
        let needed = folders.entry(part.folder).or_default();
        *needed = needed.checked_add(bytes).context("Package size is too large.")?;
    }
    crate::space::check_batch(folders.into_iter().map(|(folder, bytes)| (folder.into(), bytes)).collect()).await
}

pub(crate) async fn advance(engine: &Engine) -> Result<()> {
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM download_packages WHERE mode='running'")
        .fetch_all(&engine.db)
        .await?;
    for package in ids {
        #[allow(clippy::type_complexity)]
        let candidates: Vec<(i64, Option<i64>, String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT p.id, p.download_id, p.name, p.url, g.save_dir, d.source_url
             FROM package_parts p
             JOIN download_packages g ON g.id = p.package_id
             LEFT JOIN downloads d ON d.id = p.download_id
             WHERE p.package_id = ?1 AND p.error IS NULL
               AND (d.id IS NULL OR d.status IN ('queued','paused'))
               AND NOT EXISTS (
                 SELECT 1 FROM package_parts qp
                 JOIN downloads qd ON qd.id = qp.download_id
                 WHERE qp.package_id = ?1 AND qd.status = 'quota_paused'
               )
             ORDER BY p.part_index
             LIMIT MAX(0, ?2 - (
               SELECT COUNT(*) FROM package_parts a
               JOIN downloads b ON b.id = a.download_id
               WHERE a.package_id = ?1 AND b.status IN ('active','verifying','probing')
             ))"
        ).bind(package).bind(CONCURRENT_PARTS).fetch_all(&engine.db).await?;
        for (part, linked, name, url, folder, old_url) in candidates {
            let needs_refresh = old_url.as_deref().is_some_and(|old| {
                crate::engine::http::parse_url(&url).is_ok_and(|mut source| {
                    source.set_fragment(None);
                    source.as_str() != old
                })
            });
            let prepared = if linked.is_none() || needs_refresh || resolvers::is_landing_link(&url) {
                Some(
                    tokio::time::timeout(Duration::from_secs(180), resolvers::resolve(engine, &url))
                        .await
                        .map_err(|_| anyhow!("The server did not respond in time."))
                        .and_then(|r| r),
                )
            } else {
                None
            };
            let _control = engine.control.lock().await;
            let running: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM download_packages WHERE id=? AND mode='running')",
            )
            .bind(package)
            .fetch_one(&engine.db)
            .await?;
            if !running {
                break;
            }
            let current: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM package_parts WHERE id=? AND url=? AND error IS NULL)",
            )
            .bind(part)
            .bind(&url)
            .fetch_one(&engine.db)
            .await?;
            if !current {
                continue;
            }
            let result: Result<()> = async {
                if let Some(Ok((_, probe, _))) = prepared.as_ref() {
                    sqlx::query("UPDATE package_parts SET size=? WHERE id=?")
                        .bind(probe.length).bind(part).execute(&engine.db).await?;
                }
                check_remaining_space(engine, package).await?;
                let id = if let Some(id) = linked {
                    if let Some(prepared) = prepared {
                        let (direct, probe, session) = prepared?;
                        engine.refresh_prepared_source(id, direct.as_str(), &url, session, probe).await?;
                    }
                    id
                } else {
                    let (url, probe, session) = prepared.ok_or_else(|| anyhow!("Missing part probe"))??;
                    let name = if name.is_empty() { &probe.name } else { &name };
                    engine
                        .create_linked(
                            url.as_str(),
                            Path::new(&folder),
                            name,
                            8,
                            None,
                            session,
                            &probe,
                            None,
                            Some("Archives"),
                            None,
                            Some(part),
                        )
                        .await?
                };
                engine.start(id).await
            }
            .await;
            if let Err(error) = result {
                sqlx::query("UPDATE package_parts SET error=? WHERE id=?")
                    .bind(format!("{error:#}"))
                    .bind(part)
                    .execute(&engine.db)
                    .await?;
            }
            engine.package_ready.notify_one();
            drop(_control);
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn pause_package(e: State<'_, Engine>, package_id: i64) -> Result<(), String> {
    e.queue_power.lock().unwrap().reset();
    let _control = e.control.lock().await;
    sqlx::query("UPDATE download_packages SET mode='paused' WHERE id=? AND mode='running'")
        .bind(package_id)
        .execute(&e.db)
        .await
        .map_err(report)?;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT d.id FROM package_parts p JOIN downloads d ON d.id=p.download_id WHERE p.package_id=? AND d.status IN ('active','probing','verifying')").bind(package_id).fetch_all(&e.db).await.map_err(report)?;
    for id in ids {
        e.pause(id).await;
    }
    Ok(())
}

#[tauri::command]
pub async fn resume_package(e: State<'_, Engine>, package_id: i64) -> Result<(), String> {
    measure_unlinked_parts(&e, package_id).await.map_err(report)?;
    let _control = e.control.lock().await;
    check_remaining_space(&e, package_id).await.map_err(report)?;
    sqlx::query("UPDATE download_packages SET mode='running' WHERE id=? AND mode='paused'")
        .bind(package_id)
        .execute(&e.db)
        .await
        .map_err(report)?;
    e.package_ready.notify_one();
    Ok(())
}

#[tauri::command]
pub async fn retry_failed_parts(
    e: State<'_, Engine>,
    package_id: i64,
    part_id: Option<i64>,
) -> Result<(), String> {
    measure_unlinked_parts(&e, package_id).await.map_err(report)?;
    let _control = e.control.lock().await;
    check_remaining_space(&e, package_id).await.map_err(report)?;
    let mut tx = e.db.begin().await.map_err(report)?;
    sqlx::query("UPDATE downloads SET status='paused',error=NULL WHERE status='failed' AND id IN (SELECT download_id FROM package_parts WHERE package_id=? AND (? IS NULL OR id=?)) AND EXISTS(SELECT 1 FROM download_packages WHERE id=? AND mode<>'canceling')")
        .bind(package_id).bind(part_id).bind(part_id).bind(package_id).execute(&mut *tx).await.map_err(report)?;
    sqlx::query("UPDATE package_parts SET error=NULL WHERE package_id=? AND (? IS NULL OR id=?)")
        .bind(package_id)
        .bind(part_id)
        .bind(part_id)
        .execute(&mut *tx)
        .await
        .map_err(report)?;
    sqlx::query("UPDATE download_packages SET mode='running' WHERE id=? AND mode='paused'")
        .bind(package_id)
        .execute(&mut *tx)
        .await
        .map_err(report)?;
    tx.commit().await.map_err(report)?;
    e.package_ready.notify_one();
    Ok(())
}

#[tauri::command]
pub async fn replace_package_part_url(
    e: State<'_, Engine>,
    package_id: i64,
    part_id: i64,
    url: String,
) -> Result<(), String> {
    let url = crate::engine::http::parse_url(url.trim()).map_err(report)?;
    let _control = e.control.lock().await;
    let mut tx = e.db.begin().await.map_err(report)?;
    let updated = sqlx::query(
        "UPDATE package_parts SET url=?, size=NULL, error=NULL
         WHERE id=? AND package_id=?
           AND EXISTS(SELECT 1 FROM download_packages WHERE id=? AND mode<>'canceling')
           AND (error IS NOT NULL OR EXISTS(
             SELECT 1 FROM downloads WHERE id=package_parts.download_id AND status='failed'
           ))",
    )
    .bind(url.as_str()).bind(part_id).bind(package_id).bind(package_id)
    .execute(&mut *tx).await.map_err(report)?;
    if updated.rows_affected() == 0 {
        return Err("This part is no longer failed. Refresh the package and try again.".into());
    }
    sqlx::query("UPDATE downloads SET status='paused', error=NULL WHERE status='failed' AND id=(SELECT download_id FROM package_parts WHERE id=?)")
        .bind(part_id).execute(&mut *tx).await.map_err(report)?;
    sqlx::query("UPDATE download_packages SET mode='running' WHERE id=? AND mode='paused'")
        .bind(package_id).execute(&mut *tx).await.map_err(report)?;
    tx.commit().await.map_err(report)?;
    e.package_ready.notify_one();
    Ok(())
}

#[tauri::command]
pub async fn cancel_package(e: State<'_, Engine>, package_id: i64) -> Result<(), String> {
    e.queue_power.lock().unwrap().reset();
    let _control = e.control.lock().await;
    let extracting: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM download_packages WHERE id=? AND extraction_state='extracting')")
        .bind(package_id).fetch_one(&e.db).await.map_err(report)?;
    if extracting { return Err("Wait for package extraction to finish before clearing it.".into()); }
    sqlx::query("UPDATE download_packages SET mode='canceling' WHERE id=?")
        .bind(package_id)
        .execute(&e.db)
        .await
        .map_err(report)?;
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT download_id FROM package_parts WHERE package_id=? AND download_id IS NOT NULL",
    )
    .bind(package_id)
    .fetch_all(&e.db)
    .await
    .map_err(report)?;
    for id in ids {
        crate::dashboard::remove_transfer_locked(&e, id, false).await?;
    }
    sqlx::query("DELETE FROM download_packages WHERE id=?")
        .bind(package_id)
        .execute(&e.db)
        .await
        .map_err(report)?;
    Ok(())
}

#[tauri::command]
pub async fn open_part_page(app: tauri::AppHandle, e: State<'_, Engine>, package_id: i64, part_id: i64) -> Result<(), String> {
    let raw: String = sqlx::query_scalar("SELECT url FROM package_parts WHERE package_id=? AND id=?")
        .bind(package_id).bind(part_id).fetch_one(&e.db).await.map_err(report)?;
    let url = crate::engine::http::parse_url(&raw).map_err(report)?;
    app.opener().open_url(url.as_str(), None::<&str>).map_err(report)
}

pub(crate) async fn failed_part(e: &Engine, name: &str) -> Result<Option<(i64, String)>> {
    let rows: Vec<(i64,String)> = sqlx::query_as(
        "SELECT p.id,g.display_name FROM package_parts p JOIN download_packages g ON p.package_id=g.id
         LEFT JOIN downloads d ON d.id=p.download_id WHERE p.name=? COLLATE NOCASE AND g.mode='running'
         AND (p.error IS NOT NULL OR d.status='failed') LIMIT 2")
        .bind(name).fetch_all(&e.db).await?;
    Ok(if rows.len()==1 { rows.into_iter().next() } else { None })
}

pub(crate) async fn repair_part(e: &Engine, part: i64, direct: &str, probe: &crate::engine::http::Probe,
    session: crate::engine::http::Session) -> Result<i64> {
    let _guard = e.control.lock().await;
    ensure!(failed_part(e, &probe.name).await?.is_some_and(|(id,_)| id == part),
        "This part is no longer waiting for this file");
    ensure!(!resolvers::is_html(probe.mime.as_deref()), resolvers::LANDING_PAGE);
    let (existing, folder, name): (Option<i64>,String,String) = sqlx::query_as(
        "SELECT p.download_id,g.save_dir,p.name FROM package_parts p JOIN download_packages g ON g.id=p.package_id WHERE p.id=?")
        .bind(part).fetch_one(&e.db).await?;
    let id = if let Some(id) = existing {
        e.refresh_prepared(id,direct,session,probe.clone()).await?;
        id
    } else {
        e.create_linked(direct, Path::new(&folder), &name, 8, None, session, probe,
            None,Some("Archives"),None,Some(part)).await?
    };
    sqlx::query("UPDATE package_parts SET url=?,error=NULL WHERE id=?").bind(direct).bind(part).execute(&e.db).await?;
    Ok(id)
}

#[tauri::command]
pub async fn open_package_folder(
    app: tauri::AppHandle,
    e: State<'_, Engine>,
    package_id: i64,
) -> Result<(), String> {
    let dir: String = sqlx::query_scalar("SELECT save_dir FROM download_packages WHERE id=?")
        .bind(package_id)
        .fetch_one(&e.db)
        .await
        .map_err(report)?;
    app.opener().open_path(dir, None::<&str>).map_err(report)
}

#[tauri::command]
pub async fn open_package_hud(app: tauri::AppHandle, package_id: i64) -> Result<(), String> {
    crate::dashboard::hud_window(
        app,
        format!("hud-package-{package_id}"),
        format!("index.html?packageHud={package_id}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_distinct_links_and_prefers_decoded_fragment() {
        let links = extract("- <https://example.test/get#Game%20Name.part10.rar>\n- [part 2](https://example.test/Game%20Name.part2.rar)\n- https://example.test/Game%20Name.part2.rar");
        assert_eq!(links.len(), 2);
        let url = "https://host.example/id#Game.part001.rar";
        assert_eq!(extract(&format!("- [{url}]({url})")), vec![url.to_owned()]);
        assert_eq!(
            candidate(&links[0]).as_deref(),
            Some("Game Name.part10.rar")
        );
        assert_eq!(candidate(&links[1]).as_deref(), Some("Game Name.part2.rar"));
    }

    #[test]
    fn extracts_numeric_parts_and_cleans_package_names() {
        for name in [
            "Game_Name_--_example.site_--_.part02.RAR",
            "Game_Name.r02",
            "Game_Name.7z.002",
            "Game_Name.z02",
            "Game_Name.002",
        ] {
            assert_eq!(multipart(name), Some(("Game Name".to_owned(), 2)), "{name}");
        }
        assert_eq!(multipart("Game_Name.rar"), None);
    }
}
