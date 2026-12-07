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
    sync::{
        atomic::{AtomicU64, Ordering},
        LazyLock, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{Manager, State};
use tauri_plugin_opener::OpenerExt;

const CONCURRENT_PARTS: i64 = 3;
const MAX_BATCH: usize = 500;
const INITIAL_BROWSER_TABS: usize = 4;
const AWAITING_TTL: Duration = Duration::from_secs(30 * 60);
const WAITING_BROWSER_MSG: &str =
    "Waiting for browser download — click Download in the opened tab";

#[derive(Clone)]
struct AwaitingPart {
    package_id: i64,
    name: String,
    source_url: String,
    open_url: String,
    opened_tab: bool,
    recorded_at: Instant,
    seq: u64,
}

static NEXT_AWAITING_SEQ: AtomicU64 = AtomicU64::new(1);
static AWAITING_PARTS: LazyLock<Mutex<HashMap<i64, AwaitingPart>>> =
    LazyLock::new(Default::default);
static COPY_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*\(\d+\)(\.[^./\\]+)$").unwrap());

fn strip_duplicate_copy_suffix(name: &str) -> String {
    let trimmed = name.trim();
    COPY_SUFFIX.replace(trimmed, "$1").into_owned()
}

fn normalize_source_url(raw: &str) -> String {
    if let Ok(mut url) = crate::engine::http::parse_url(raw.trim()) {
        url.set_fragment(None);
        url.to_string()
    } else {
        raw.split('#').next().unwrap_or(raw).trim().to_owned()
    }
}

pub(crate) fn match_part_name(expected_name: &str, incoming_name: &str) -> bool {
    let a = strip_duplicate_copy_suffix(expected_name);
    let b = strip_duplicate_copy_suffix(incoming_name);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a.eq_ignore_ascii_case(&b) {
        return true;
    }
    match (multipart(&a), multipart(&b)) {
        (Some((base_a, idx_a)), Some((base_b, idx_b))) => {
            idx_a == idx_b && base_a.eq_ignore_ascii_case(&base_b)
        }
        _ => false,
    }
}

pub(crate) fn record_awaiting_part(
    part_id: i64,
    package_id: i64,
    name: String,
    raw_url: String,
    opened_tab: bool,
) {
    let Ok(mut map) = AWAITING_PARTS.lock() else {
        return;
    };
    let now = Instant::now();
    map.retain(|_, entry| now.duration_since(entry.recorded_at) < AWAITING_TTL);
    let source_url = normalize_source_url(&raw_url);
    map.insert(
        part_id,
        AwaitingPart {
            package_id,
            name,
            source_url,
            open_url: raw_url,
            opened_tab,
            recorded_at: now,
            seq: NEXT_AWAITING_SEQ.fetch_add(1, Ordering::Relaxed),
        },
    );
}

fn clear_awaiting_part(part_id: i64) {
    if let Ok(mut map) = AWAITING_PARTS.lock() {
        map.remove(&part_id);
    }
}

fn clear_awaiting_package(package_id: i64) {
    if let Ok(mut map) = AWAITING_PARTS.lock() {
        map.retain(|_, entry| entry.package_id != package_id);
    }
}

fn take_next_unopened_tab(package_id: i64) -> Option<String> {
    let Ok(mut map) = AWAITING_PARTS.lock() else {
        return None;
    };
    let now = Instant::now();
    map.retain(|_, entry| now.duration_since(entry.recorded_at) < AWAITING_TTL);
    let next_id = map
        .iter()
        .filter(|(_, entry)| entry.package_id == package_id && !entry.opened_tab)
        .min_by_key(|(&part_id, entry)| (entry.seq, part_id))
        .map(|(&part_id, _)| part_id)?;
    let entry = map.get_mut(&next_id)?;
    entry.opened_tab = true;
    Some(entry.open_url.clone())
}

fn awaiting_part_ids_matching(incoming_name: &str) -> Vec<(i64, i64)> {
    let Ok(mut map) = AWAITING_PARTS.lock() else {
        return Vec::new();
    };
    let now = Instant::now();
    map.retain(|_, entry| now.duration_since(entry.recorded_at) < AWAITING_TTL);
    map.iter()
        .filter(|(_, entry)| match_part_name(&entry.name, incoming_name))
        .map(|(&part_id, entry)| (part_id, entry.package_id))
        .collect()
}

fn has_any_awaiting_parts() -> bool {
    let Ok(mut map) = AWAITING_PARTS.lock() else {
        return false;
    };
    let now = Instant::now();
    map.retain(|_, entry| now.duration_since(entry.recorded_at) < AWAITING_TTL);
    !map.is_empty()
}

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
        r"(?i)^(.+?)(?:\.part([0-9]+)\.(?:rar|7z|zip|iso|bin)|\.r([0-9]{2,})|\.(?:7z|zip|rar)\.([0-9]{3,})|\.z([0-9]{2,})|\.([0-9]{3,})|[-_](?:bin|part|disk|disc)?0*([0-9]{2,})\.bin)$",
    )
    .unwrap()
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

fn clean_base(raw: &str) -> String {
    let base = SITE_TAG.replace_all(raw, "");
    base.replace('_', " ")
        .trim_matches([' ', '-', '.'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn multipart(name: &str) -> Option<(String, i64)> {
    let stripped = strip_duplicate_copy_suffix(name);
    let caps = SUFFIX.captures(&stripped)?;
    let index = (2..=7)
        .find_map(|i| caps.get(i))?
        .as_str()
        .parse::<i64>()
        .ok()?;
    let clean = clean_base(caps.get(1)?.as_str());
    (!clean.is_empty()).then_some((clean, index))
}

fn standalone_rar_base(name: &str) -> Option<String> {
    let stripped = strip_duplicate_copy_suffix(name);
    if multipart(&stripped).is_some() {
        return None;
    }
    let (stem, ext) = stripped.rsplit_once('.')?;
    if !ext.eq_ignore_ascii_case("rar") {
        return None;
    }
    let clean = clean_base(stem);
    (!clean.is_empty()).then_some(clean)
}

fn is_rar_split_volume(name: &str) -> bool {
    let stripped = strip_duplicate_copy_suffix(name);
    stripped.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.len() >= 3
            && ext.as_bytes()[0].eq_ignore_ascii_case(&b'r')
            && ext.as_bytes()[1..].iter().all(u8::is_ascii_digit)
    })
}

fn insert_preserving_url(parts: &mut BTreeMap<i64, Candidate>, preferred: i64, item: Candidate) {
    let mut slot = preferred;
    while parts.contains_key(&slot) {
        slot += 1;
    }
    parts.insert(slot, item);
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
    let mut others = Vec::new();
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
            insert_preserving_url(&mut group.parts, index, item);
        } else {
            others.push(item);
        }
    }
    let mut singles = Vec::new();
    let mut unnamed = BTreeMap::new();
    for item in others {
        if let Some(base) = standalone_rar_base(&item.name).filter(|_| crate::engine::valid_name(&item.name)) {
            if let Some(group) = groups
                .get_mut(&base.to_lowercase())
                .filter(|g| g.parts.values().any(|p| is_rar_split_volume(&p.name)))
            {
                if group.parts.contains_key(&0) {
                    group.parts = std::mem::take(&mut group.parts)
                        .into_iter()
                        .map(|(k, v)| (k + 1, v))
                        .collect();
                }
                insert_preserving_url(&mut group.parts, 0, item);
                continue;
            }
        }
        if !resolvers::is_landing_link(&item.url) && item.name.contains('.') {
            singles.push(item.url);
        } else {
            let preserved_name =
                if crate::engine::valid_name(&item.name) && item.name.contains('.') {
                    item.name
                } else {
                    String::new()
                };
            unnamed.insert(
                unnamed.len() as i64 + 1,
                Candidate {
                    name: preserved_name,
                    ..item
                },
            );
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
#[serde(rename_all = "camelCase")]
pub struct Preview {
    packages: Vec<(String, usize)>,
    singles: usize,
    landing_urls: Vec<String>,
    landing_hosts: Vec<String>,
}

fn is_verification_gated(err: &anyhow::Error) -> bool {
    if err.chain().any(|cause| cause.is::<resolvers::ResolverError>()) {
        return true;
    }
    let msg = format!("{err:#}");
    msg.contains(resolvers::HOST_BLOCKED)
        || msg.contains("HTTP 403")
        || msg.contains("HTTP 503")
}

async fn detect_landing_urls(engine: &Engine, urls: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut landing_urls = Vec::new();
    let mut landing_by_host: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unknown = Vec::new();
    for url in urls {
        if resolvers::is_landing_link(&url) {
            if let Some(host) = reqwest::Url::parse(&url)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_ascii_lowercase()))
            {
                landing_by_host.entry(host).or_default().push(url);
            }
        } else {
            unknown.push(url);
        }
    }
    if !landing_by_host.is_empty() {
        let mut checks = stream::iter(landing_by_host.into_iter())
            .map(|(_, host_urls)| {
                let engine = engine.clone();
                async move {
                    let gated = match host_urls.first() {
                        Some(sample_url) => matches!(
                            tokio::time::timeout(
                                Duration::from_millis(2500),
                                resolvers::resolve(&engine, sample_url),
                            )
                            .await,
                            Ok(Err(err)) if is_verification_gated(&err)
                        ),
                        None => false,
                    };
                    (host_urls, gated)
                }
            })
            .buffer_unordered(4);
        while let Some((host_urls, gated)) = checks.next().await {
            if gated {
                landing_urls.extend(host_urls);
            }
        }
    }
    if !unknown.is_empty() {
        let engine = engine.clone();
        let mut checks = stream::iter(unknown.into_iter().take(12))
            .map(move |url| {
                let engine = engine.clone();
                async move {
                    let is_html = tokio::time::timeout(
                        Duration::from_millis(1500),
                        engine.head_is_html(&url),
                    )
                    .await
                    .unwrap_or(false);
                    (url, is_html)
                }
            })
            .buffer_unordered(4);
        let _ = tokio::time::timeout(Duration::from_millis(2500), async {
            while let Some((url, is_html)) = checks.next().await {
                if is_html {
                    landing_urls.push(url);
                }
            }
        })
        .await;
    }
    let mut hosts = Vec::new();
    for raw in &landing_urls {
        if let Ok(parsed) = reqwest::Url::parse(raw) {
            if let Some(host) = parsed.host_str() {
                let clean = host.trim_start_matches("www.").to_ascii_lowercase();
                if !hosts.contains(&clean) {
                    hosts.push(clean);
                }
            }
        }
    }
    (landing_urls, hosts)
}

#[tauri::command]
pub async fn preview_batch_urls(
    e: State<'_, Engine>,
    text: String,
) -> Result<Preview, String> {
    let plan = plan(&text).map_err(report)?;
    let all_urls: Vec<String> = plan
        .groups
        .iter()
        .flat_map(|g| g.parts.values().map(|p| p.url.clone()))
        .chain(plan.singles.iter().cloned())
        .collect();
    let (landing_urls, landing_hosts) = detect_landing_urls(&e, all_urls).await;
    Ok(Preview {
        packages: plan
            .groups
            .into_iter()
            .map(|g| (g.name, g.parts.len()))
            .collect(),
        singles: plan.singles.len(),
        landing_urls,
        landing_hosts,
    })
}

#[tauri::command]
pub async fn resolve_batch_via_browser(
    app: tauri::AppHandle,
    e: State<'_, Engine>,
    text: String,
    create_subfolder: bool,
    auto_extract: bool,
) -> Result<Option<String>, String> {
    let plan = plan(&text).map_err(report)?;
    let all_urls: Vec<String> = plan
        .groups
        .iter()
        .flat_map(|g| g.parts.values().map(|p| p.url.clone()))
        .chain(plan.singles.iter().cloned())
        .collect();
    let (landing_list, _) = detect_landing_urls(&e, all_urls).await;
    let landing_set: HashSet<String> = landing_list.iter().cloned().collect();
    let root = crate::space::configured_save_dir(&app, &e.db).await;
    let mut tx = e.db.begin().await.map_err(report)?;
    let mut to_open: Vec<String> = Vec::new();
    let mut awaiting_records: Vec<(i64, i64, String, String, bool)> = Vec::new();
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
        let package_id: i64 = sqlx::query_scalar(
            "INSERT INTO download_packages(display_name,save_dir,mode,auto_extract) VALUES(?,?,'running',?) RETURNING id",
        )
        .bind(group.name)
        .bind(folder.to_string_lossy().as_ref())
        .bind(auto_extract)
        .fetch_one(&mut *tx)
        .await
        .map_err(report)?;
        if create_subfolder && group.unnamed {
            folder = root.join(format!("Pasted links {package_id}"));
            sqlx::query("UPDATE download_packages SET save_dir=? WHERE id=?")
                .bind(folder.to_string_lossy().as_ref())
                .bind(package_id)
                .execute(&mut *tx)
                .await
                .map_err(report)?;
        }
        for (index, part) in group.parts {
            let is_landing = landing_set.contains(&part.url);
            let initial_error = is_landing.then_some(WAITING_BROWSER_MSG);
            let part_id: i64 = sqlx::query_scalar(
                "INSERT INTO package_parts(package_id,part_index,name,url,size,error) VALUES(?,?,?,?,NULL,?) RETURNING id",
            )
            .bind(package_id)
            .bind(index)
            .bind(&part.name)
            .bind(&part.url)
            .bind(initial_error)
            .fetch_one(&mut *tx)
            .await
            .map_err(report)?;
            if is_landing {
                let opened_tab = to_open.len() < INITIAL_BROWSER_TABS;
                if opened_tab {
                    to_open.push(part.url.clone());
                }
                awaiting_records.push((part_id, package_id, part.name, part.url, opened_tab));
            }
        }
    }
    tx.commit().await.map_err(report)?;
    for (part_id, package_id, name, raw_url, opened_tab) in awaiting_records {
        record_awaiting_part(part_id, package_id, name, raw_url, opened_tab);
    }
    for url in plan.singles {
        if landing_set.contains(&url) {
            if to_open.len() < INITIAL_BROWSER_TABS {
                to_open.push(url);
            }
        } else {
            let _ = crate::commands::start_download(
                app.clone(),
                app.state(),
                url,
                None,
                Some(false),
                8,
                None,
            )
            .await;
        }
    }
    e.package_ready.notify_one();
    if !app.webview_windows().is_empty() {
        use tauri::Emitter;
        let _ = app.emit("dashboard-changed", ());
    }
    let opened_count = to_open.len();
    if !to_open.is_empty() {
        let opener_app = app.clone();
        tauri::async_runtime::spawn(async move {
            for (idx, raw) in to_open.into_iter().enumerate() {
                if idx > 0 {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                }
                if let Ok(url) = crate::engine::http::parse_url(&raw) {
                    let _ = opener_app.opener().open_url(url.as_str(), None::<&str>);
                }
            }
        });
    }
    Ok(Some(format!(
        "Opened {opened_count} browser tab{} — click Download on each page and SignalField will attach parts to your bundle automatically.",
        if opened_count == 1 { "" } else { "s" }
    )))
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
    let root = crate::space::configured_save_dir(&app, &e.db).await;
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
                }).or_else(|| {
                    paths.iter().map(Path::new).find(|path| {
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
                        name.ends_with(".rar") && standalone_rar_base(&name).is_some()
                    })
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
pub async fn cancel_package(
    app: tauri::AppHandle,
    e: State<'_, Engine>,
    package_id: i64,
) -> Result<(), String> {
    e.queue_power.lock().unwrap().reset();
    {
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
        clear_awaiting_package(package_id);
    }
    if !app.webview_windows().is_empty() {
        use tauri::Emitter;
        let _ = app.emit("dashboard-changed", ());
    }
    Ok(())
}

#[tauri::command]
pub async fn open_part_page(app: tauri::AppHandle, e: State<'_, Engine>, package_id: i64, part_id: i64) -> Result<(), String> {
    let (raw, name): (String, String) = sqlx::query_as("SELECT url, name FROM package_parts WHERE package_id=? AND id=?")
        .bind(package_id).bind(part_id).fetch_one(&e.db).await.map_err(report)?;
    record_awaiting_part(part_id, package_id, name, raw.clone(), true);
    // Also register sibling failed parts of this bundle so resolving them in any order auto-rebinds.
    if let Ok(siblings) = sqlx::query_as::<_, (i64, String, String)>(
        "SELECT p.id, p.name, p.url FROM package_parts p LEFT JOIN downloads d ON d.id=p.download_id
         WHERE p.package_id=? AND p.id<>? AND (p.error IS NOT NULL OR d.status='failed')",
    )
    .bind(package_id)
    .bind(part_id)
    .fetch_all(&e.db)
    .await
    {
        for (sib_id, sib_name, sib_url) in siblings {
            record_awaiting_part(sib_id, package_id, sib_name, sib_url, true);
        }
    }
    let url = crate::engine::http::parse_url(&raw).map_err(report)?;
    app.opener().open_url(url.as_str(), None::<&str>).map_err(report)
}

#[tauri::command]
pub async fn open_failed_parts_in_browser(
    app: tauri::AppHandle,
    e: State<'_, Engine>,
    package_id: i64,
) -> Result<usize, String> {
    let parts: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT p.id, p.name, p.url FROM package_parts p LEFT JOIN downloads d ON d.id=p.download_id
         WHERE p.package_id=? AND (p.error IS NOT NULL OR d.status='failed') ORDER BY p.part_index",
    )
    .bind(package_id)
    .fetch_all(&e.db)
    .await
    .map_err(report)?;
    let mut urls = Vec::new();
    for (part_id, name, raw) in parts {
        let parsed = crate::engine::http::parse_url(&raw).ok();
        let opened_tab = parsed.is_some() && urls.len() < INITIAL_BROWSER_TABS;
        record_awaiting_part(part_id, package_id, name, raw, opened_tab);
        if opened_tab {
            if let Some(url) = parsed {
                urls.push(url.to_string());
            }
        }
    }
    let count = urls.len();
    if !urls.is_empty() {
        let opener_app = app.clone();
        tauri::async_runtime::spawn(async move {
            for (idx, url) in urls.into_iter().enumerate() {
                if idx > 0 {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                }
                let _ = opener_app.opener().open_url(&url, None::<&str>);
            }
        });
    }
    Ok(count)
}

pub(crate) async fn failed_part(e: &Engine, name: &str) -> Result<Option<(i64, String)>> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT p.id, g.display_name, p.name FROM package_parts p JOIN download_packages g ON p.package_id=g.id
         LEFT JOIN downloads d ON d.id=p.download_id WHERE g.mode<>'canceling'
         AND (p.error IS NOT NULL OR d.status='failed')",
    )
    .fetch_all(&e.db)
    .await?;
    let mut matches = rows
        .into_iter()
        .filter(|(_, _, part_name)| match_part_name(part_name, name))
        .map(|(id, display_name, _)| (id, display_name));
    let first = matches.next();
    if matches.next().is_some() {
        Ok(None)
    } else {
        Ok(first)
    }
}

async fn is_part_waiting(e: &Engine, part_id: i64) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM package_parts p
            JOIN download_packages g ON g.id = p.package_id
            LEFT JOIN downloads d ON d.id = p.download_id
            WHERE p.id = ? AND g.mode <> 'canceling'
              AND (p.error IS NOT NULL OR d.status = 'failed')
        )",
    )
    .bind(part_id)
    .fetch_one(&e.db)
    .await?)
}

pub(crate) async fn repair_part(e: &Engine, part: i64, direct: &str, probe: &crate::engine::http::Probe,
    session: crate::engine::http::Session) -> Result<i64> {
    let _guard = e.control.lock().await;
    ensure!(is_part_waiting(e, part).await?, "This part is no longer waiting for this file");
    ensure!(!resolvers::is_html(probe.mime.as_deref()), resolvers::LANDING_PAGE);
    let (existing, folder, name, package_id): (Option<i64>,String,String,i64) = sqlx::query_as(
        "SELECT p.download_id,g.save_dir,p.name,p.package_id FROM package_parts p JOIN download_packages g ON g.id=p.package_id WHERE p.id=?")
        .bind(part).fetch_one(&e.db).await?;
    let resolved_name = if name.trim().is_empty() { probe.name.clone() } else { name };
    let id = if let Some(id) = existing {
        e.refresh_prepared(id,direct,session,probe.clone()).await?;
        id
    } else {
        e.create_linked(direct, Path::new(&folder), &resolved_name, 8, None, session, probe,
            None,Some("Archives"),None,Some(part)).await?
    };
    sqlx::query("UPDATE package_parts SET url=?,name=?,size=COALESCE(?,size),error=NULL WHERE id=?")
        .bind(direct)
        .bind(&resolved_name)
        .bind(probe.length)
        .bind(part)
        .execute(&e.db)
        .await?;
    sqlx::query("UPDATE download_packages SET mode='running' WHERE id=? AND mode='paused'")
        .bind(package_id)
        .execute(&e.db)
        .await?;
    clear_awaiting_part(part);
    Ok(id)
}

fn same_host_family(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    if let (Some(fa), Some(fb)) = (resolvers::host_family(a), resolvers::host_family(b)) {
        return fa == fb;
    }
    let (Some(ha), Some(hb)) = (a.host_str(), b.host_str()) else {
        return false;
    };
    let ha = ha.trim_start_matches("www.").to_ascii_lowercase();
    let hb = hb.trim_start_matches("www.").to_ascii_lowercase();
    ha == hb
        || ha.strip_suffix(&hb).is_some_and(|p| p.ends_with('.'))
        || hb.strip_suffix(&ha).is_some_and(|p| p.ends_with('.'))
}

async fn match_awaiting_by_referrer(e: &Engine, referrer: &str) -> Result<Option<(i64, i64)>> {
    let trimmed = referrer.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let ref_norm = normalize_source_url(trimmed);
    let awaiting_matches: Vec<(i64, i64, u64)> = {
        let Ok(mut map) = AWAITING_PARTS.lock() else {
            return Ok(None);
        };
        let now = Instant::now();
        map.retain(|_, entry| now.duration_since(entry.recorded_at) < AWAITING_TTL);
        let mut list: Vec<(i64, i64, u64)> = map
            .iter()
            .filter(|(_, entry)| !entry.source_url.is_empty() && entry.source_url == ref_norm)
            .map(|(&part_id, entry)| (part_id, entry.package_id, entry.seq))
            .collect();
        list.sort_by_key(|&(part_id, _, seq)| (seq, part_id));
        list
    };
    for (part_id, package_id, _) in awaiting_matches {
        if is_part_waiting(e, part_id).await? {
            return Ok(Some((part_id, package_id)));
        }
        clear_awaiting_part(part_id);
    }
    let db_rows: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT p.id, p.package_id, p.url
         FROM package_parts p
         JOIN download_packages g ON g.id = p.package_id
         LEFT JOIN downloads d ON d.id = p.download_id
         WHERE g.mode <> 'canceling'
           AND (p.error IS NOT NULL OR d.status = 'failed')
         ORDER BY p.part_index, p.id",
    )
    .fetch_all(&e.db)
    .await?;
    for (part_id, package_id, url) in db_rows {
        if normalize_source_url(&url) == ref_norm {
            return Ok(Some((part_id, package_id)));
        }
    }
    Ok(None)
}

async fn find_awaiting_part_in_db(e: &Engine, incoming_name: &str) -> Result<Option<(i64, i64)>> {
    let awaiting = awaiting_part_ids_matching(incoming_name);
    if !awaiting.is_empty() {
        let mut live = Vec::new();
        for (part_id, package_id) in awaiting {
            if is_part_waiting(e, part_id).await? {
                live.push((part_id, package_id));
            } else {
                clear_awaiting_part(part_id);
            }
        }
        if live.len() == 1 {
            return Ok(Some(live[0]));
        }
    }
    Ok(None)
}

async fn match_awaiting_fifo_same_host(
    e: &Engine,
    offer_url: &str,
    offer_referrer: &str,
) -> Result<Option<(i64, i64)>> {
    let offer_parsed = reqwest::Url::parse(offer_url).ok();
    let ref_parsed = (!offer_referrer.trim().is_empty())
        .then(|| reqwest::Url::parse(offer_referrer.trim()).ok())
        .flatten();
    if offer_parsed.is_none() && ref_parsed.is_none() {
        return Ok(None);
    }
    let candidates: Vec<(i64, i64, u64)> = {
        let Ok(mut map) = AWAITING_PARTS.lock() else {
            return Ok(None);
        };
        let now = Instant::now();
        map.retain(|_, entry| now.duration_since(entry.recorded_at) < AWAITING_TTL);
        let mut list: Vec<(i64, i64, u64)> = map
            .iter()
            .filter(|(_, entry)| entry.name.trim().is_empty())
            .filter(|(_, entry)| {
                let Ok(entry_url) = reqwest::Url::parse(&entry.source_url) else {
                    return false;
                };
                offer_parsed
                    .as_ref()
                    .is_some_and(|u| same_host_family(&entry_url, u))
                    || ref_parsed
                        .as_ref()
                        .is_some_and(|r| same_host_family(&entry_url, r))
            })
            .map(|(&part_id, entry)| (part_id, entry.package_id, entry.seq))
            .collect();
        list.sort_by_key(|&(part_id, _, seq)| (seq, part_id));
        list
    };
    for (part_id, package_id, _) in candidates {
        if is_part_waiting(e, part_id).await? {
            return Ok(Some((part_id, package_id)));
        }
        clear_awaiting_part(part_id);
    }
    Ok(None)
}

pub(crate) async fn try_auto_rebind_offer(
    app: &tauri::AppHandle,
    e: &Engine,
    offer: &swiftfetch_bridge::Offer,
    mut session: crate::engine::http::Session,
) -> Result<Option<i64>> {
    if !has_any_awaiting_parts() {
        return Ok(None);
    }
    if session.referer.is_none() {
        if let Ok(parsed) = reqwest::Url::parse(&offer.url) {
            match parsed.host_str() {
                Some("dl.fuckingfast.co") => {
                    session.referer = Some(reqwest::header::HeaderValue::from_static(
                        "https://fuckingfast.co/",
                    ));
                }
                Some("dl.fuckingfast.net") => {
                    session.referer = Some(reqwest::header::HeaderValue::from_static(
                        "https://fuckingfast.net/",
                    ));
                }
                _ => {}
            }
        }
    }

    let mut matched_part = match_awaiting_by_referrer(e, &offer.referrer).await?;
    if matched_part.is_none() {
        let initial_name = if !offer.filename.trim().is_empty() {
            offer.filename.clone()
        } else {
            candidate(&offer.url).unwrap_or_default()
        };
        if !initial_name.is_empty() {
            matched_part = find_awaiting_part_in_db(e, &initial_name).await?;
        }
    }

    let mut probed = None;
    if matched_part.is_none() {
        let probe = e.probe_browser(&offer.url, &session).await?;
        matched_part = find_awaiting_part_in_db(e, &probe.name).await?;
        probed = Some(probe);
    }
    if matched_part.is_none() {
        matched_part = match_awaiting_fifo_same_host(e, &offer.url, &offer.referrer).await?;
    }
    let Some((part_id, package_id)) = matched_part else {
        return Ok(None);
    };

    let mut probe = match probed {
        Some(p) => p,
        None => e.probe_browser(&offer.url, &session).await?,
    };
    if !offer.filename.trim().is_empty() && crate::engine::valid_name(&offer.filename) {
        probe.name = offer.filename.clone();
    }
    ensure!(
        !resolvers::is_html(probe.mime.as_deref()),
        resolvers::LANDING_PAGE
    );
    let download_id = repair_part(e, part_id, &offer.url, &probe, session).await?;
    e.start(download_id).await?;
    e.package_ready.notify_one();
    if !app.webview_windows().is_empty() {
        use tauri::Emitter;
        let _ = app.emit("dashboard-changed", ());
    }
    if let Some(next_raw) = take_next_unopened_tab(package_id) {
        if let Ok(next_url) = crate::engine::http::parse_url(&next_raw) {
            let _ = app.opener().open_url(next_url.as_str(), None::<&str>);
        }
    }
    Ok(Some(download_id))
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

    #[test]
    fn matches_awaiting_bundle_part_names_across_padding_and_copy_suffixes() {
        assert!(match_part_name(
            "Game_Name_--_example.site_--_.part01.rar",
            "Game_Name.part1.rar"
        ));
        assert!(match_part_name(
            "Game_Name.part02.rar",
            "Game_Name.part02 (1).rar"
        ));
        assert!(!match_part_name(
            "Game_Name.part01.rar",
            "Game_Name.part02.rar"
        ));
        record_awaiting_part(
            9901,
            42,
            "Game_Name.part01.rar".into(),
            "https://example.test/p1".into(),
            true,
        );
        assert_eq!(
            awaiting_part_ids_matching("Game_Name.part1 (1).rar"),
            vec![(9901, 42)]
        );
        clear_awaiting_part(9901);
        assert!(awaiting_part_ids_matching("Game_Name.part1.rar").is_empty());
    }

    #[test]
    fn batch_39_links_30_plus_9_and_rar_set_and_fragment_names_preserved() {
        let mut lines = Vec::new();
        let long_title = "Very_Long_Repack_Title_With_Extra_Edition_Tags_And_Bonus_Soundtracks_And_All_DLC_Packages_And_High_Resolution_Texture_Pack_And_Metadata_Section_Exceeding_180_Characters_Without_Varying";
        for i in 1..=30 {
            let line = format!(
                "https://fuckingfast.co/p{i}#{long_title}_--_repack-site.org_--_.part{i:02}.rar"
            );
            assert!(candidate(&line).unwrap().chars().count() > 180);
            lines.push(line);
        }
        for i in 1..=9 {
            lines.push(format!("https://fuckingfast.co/b{i}#fg-{i:02}.bin"));
        }
        let batch_plan = plan(&lines.join("\n")).unwrap();
        assert_eq!(batch_plan.singles.len(), 0);
        assert_eq!(batch_plan.groups.len(), 2);
        let counts: BTreeMap<String, usize> = batch_plan
            .groups
            .iter()
            .map(|g| (g.name.clone(), g.parts.len()))
            .collect();
        assert_eq!(counts.get("fg").copied(), Some(9));
        let total: usize = batch_plan.groups.iter().map(|g| g.parts.len()).sum();
        assert_eq!(total, 39);

        // 30-volume old-style RAR set (.rar + .r00..r28) + 9 .bin files
        let mut rar_lines = vec!["https://fuckingfast.co/r_main#My_Repack.rar".to_string()];
        for i in 0..29 {
            rar_lines.push(format!("https://fuckingfast.co/r_{i}#My_Repack.r{i:02}"));
        }
        for i in 1..=9 {
            rar_lines.push(format!(
                "https://fuckingfast.co/bin_{i}#My_Repack_Setup-bin{i:02}.bin"
            ));
        }
        let rar_plan = plan(&rar_lines.join("\n")).unwrap();
        assert_eq!(rar_plan.singles.len(), 0);
        assert_eq!(rar_plan.groups.len(), 2);
        let rar_total: usize = rar_plan.groups.iter().map(|g| g.parts.len()).sum();
        assert_eq!(rar_total, 39);
        let rar_group = rar_plan
            .groups
            .iter()
            .find(|g| g.name == "My Repack")
            .unwrap();
        assert_eq!(rar_group.parts.len(), 30);
        assert_eq!(
            rar_group.parts.values().next().unwrap().name,
            "My_Repack.rar"
        );

        // Duplicate index does not drop distinct URLs
        let dup_plan = plan(
            "https://fuckingfast.co/a1#Demo.part01.rar\nhttps://fuckingfast.co/a2#Demo.part01%20(1).rar",
        )
        .unwrap();
        assert_eq!(dup_plan.groups.len(), 1);
        assert_eq!(dup_plan.groups[0].parts.len(), 2);

        // Pasted links preserves valid #fragment filenames while wiping bare IDs
        let pasted_plan = plan(
            "https://fuckingfast.co/id1#Bonus%20Soundtrack.zip\nhttps://fuckingfast.co/id2",
        )
        .unwrap();
        let pasted = pasted_plan
            .groups
            .iter()
            .find(|g| g.unnamed)
            .unwrap();
        assert_eq!(pasted.parts.len(), 2);
        assert_eq!(pasted.parts.get(&1).unwrap().name, "Bonus Soundtrack.zip");
        assert_eq!(pasted.parts.get(&2).unwrap().name, "");
    }

    #[test]
    fn awaiting_part_matches_by_referrer_and_fifo_when_name_is_empty() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let root = std::env::temp_dir().join(format!(
                "swiftfetch-pkg-rebind-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&root).unwrap();
            let db = crate::storage::open(&root.join("test.sqlite3"))
                .await
                .unwrap();
            let engine = Engine::open(db.clone(), |_| {}).await.unwrap();

            let pkg_id: i64 = sqlx::query_scalar(
                "INSERT INTO download_packages(display_name, save_dir, mode) VALUES('Pasted links', ?, 'running') RETURNING id",
            )
            .bind(root.to_string_lossy().as_ref())
            .fetch_one(&db)
            .await
            .unwrap();

            let p1: i64 = sqlx::query_scalar(
                "INSERT INTO package_parts(package_id, part_index, name, url, error) VALUES(?, 1, '', 'https://fuckingfast.co/abc123#ignored', 'Waiting') RETURNING id",
            )
            .bind(pkg_id)
            .fetch_one(&db)
            .await
            .unwrap();
            let p2: i64 = sqlx::query_scalar(
                "INSERT INTO package_parts(package_id, part_index, name, url, error) VALUES(?, 2, '', 'https://fuckingfast.co/def456', 'Waiting') RETURNING id",
            )
            .bind(pkg_id)
            .fetch_one(&db)
            .await
            .unwrap();

            record_awaiting_part(
                p1,
                pkg_id,
                String::new(),
                "https://fuckingfast.co/abc123#ignored".into(),
                true,
            );
            record_awaiting_part(
                p2,
                pkg_id,
                String::new(),
                "https://fuckingfast.co/def456".into(),
                false,
            );

            assert_eq!(
                match_awaiting_by_referrer(&engine, "https://fuckingfast.co/abc123")
                    .await
                    .unwrap(),
                Some((p1, pkg_id))
            );
            assert_eq!(
                match_awaiting_fifo_same_host(
                    &engine,
                    "https://dl.fuckingfast.co/dl/token999",
                    "https://fuckingfast.co/"
                )
                .await
                .unwrap(),
                Some((p1, pkg_id))
            );
            assert_eq!(
                take_next_unopened_tab(pkg_id).as_deref(),
                Some("https://fuckingfast.co/def456")
            );
            assert!(take_next_unopened_tab(pkg_id).is_none());

            clear_awaiting_package(pkg_id);
            assert_eq!(
                match_awaiting_by_referrer(&engine, "https://fuckingfast.co/abc123")
                    .await
                    .unwrap(),
                Some((p1, pkg_id))
            );

            drop(engine);
            db.close().await;
            for attempt in 0..20 {
                match std::fs::remove_dir_all(&root) {
                    Ok(()) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                    Err(e) if attempt < 19 && matches!(e.raw_os_error(), Some(32 | 145)) => {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    Err(e) => panic!("Failed to clean up package test dir: {e}"),
                }
            }
        });
    }
}
