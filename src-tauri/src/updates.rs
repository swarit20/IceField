use semver::Version;
use serde::{Deserialize, Serialize};
use std::{sync::Mutex, time::Duration};
use tauri::{ipc::Channel, AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::{Update, UpdaterExt};

pub const UPDATE_MANIFEST_URL: &str = "PLACEHOLDER FOR GITHUB PAGE";
pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/swarit20/SignalField/releases/latest";
pub const LATEST_RELEASE_URL: &str =
    "https://github.com/swarit20/SignalField/releases/latest";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const GITHUB_STARTUP_DELAY: Duration = Duration::from_secs(3);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_RELEASE_BODY_BYTES: usize = 256 * 1024;

#[derive(Clone, Serialize)]
pub struct UpdateStatus {
    state: &'static str,
    version: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct GithubUpdateStatus {
    pub update_available: bool,
    pub latest_version: String,
    pub release_url: String,
}

impl GithubUpdateStatus {
    fn up_to_date(current: &str) -> Self {
        Self {
            update_available: false,
            latest_version: current.trim().trim_start_matches(['v', 'V']).to_string(),
            release_url: LATEST_RELEASE_URL.to_string(),
        }
    }
}

#[derive(Deserialize)]
struct Manifest {
    version: Version,
    min_version: Option<Version>,
    url: Option<String>,
}

#[derive(Deserialize)]
struct GithubReleasePayload {
    tag_name: String,
    html_url: Option<String>,
}

struct Pending {
    status: UpdateStatus,
    installer: Installer,
}

#[derive(Clone)]
enum Installer {
    Signed(Box<Update>),
    Browser(reqwest::Url),
}

#[derive(Default)]
pub struct Updates {
    pending: Mutex<Option<Pending>>,
    github: Mutex<Option<GithubUpdateStatus>>,
    install: tokio::sync::Mutex<()>,
}

fn https_url(raw: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

impl Updates {
    fn status(&self) -> UpdateStatus {
        self.pending.lock().unwrap().as_ref().map_or(
            UpdateStatus {
                state: "up_to_date",
                version: None,
            },
            |pending| pending.status.clone(),
        )
    }
}

pub(crate) fn is_repo_release_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.origin().ascii_serialization() == "https://github.com"
        && url.query().is_none()
        && url.fragment().is_none()
        && (url.path() == "/swarit20/SignalField/releases"
            || url.path() == "/swarit20/SignalField/releases/latest"
            || (url.path().starts_with("/swarit20/SignalField/releases/tag/")
                && !url.path().contains("..")))
}

fn safe_github_release_url(raw: Option<&str>) -> String {
    raw.and_then(https_url)
        .filter(is_repo_release_url)
        .map(String::from)
        .unwrap_or_else(|| LATEST_RELEASE_URL.to_string())
}

fn parse_semver_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = match parts.next() {
        Some(part) if !part.is_empty() => part.parse::<u64>().ok()?,
        _ => 0,
    };
    let patch = match parts.next() {
        Some(part) if !part.is_empty() => part.parse::<u64>().ok()?,
        _ => 0,
    };
    Some((major, minor, patch))
}

fn parse_github_release(body: &[u8], current_raw: &str) -> anyhow::Result<GithubUpdateStatus> {
    let payload: GithubReleasePayload = serde_json::from_slice(body)?;
    let latest = parse_semver_tuple(&payload.tag_name)
        .ok_or_else(|| anyhow::anyhow!("Invalid GitHub release tag: {}", payload.tag_name))?;
    let current = parse_semver_tuple(current_raw)
        .ok_or_else(|| anyhow::anyhow!("Invalid current app version: {current_raw}"))?;
    let latest_version = format!("{}.{}.{}", latest.0, latest.1, latest.2);
    println!(
        "[SignalField Update] Parsed tag_name='{}' -> {} vs current={}",
        payload.tag_name, latest_version, current_raw
    );
    Ok(GithubUpdateStatus {
        update_available: latest > current,
        latest_version,
        release_url: safe_github_release_url(payload.html_url.as_deref()),
    })
}

async fn read_bounded_body(mut response: reqwest::Response) -> anyhow::Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            body.len() + chunk.len() <= MAX_RELEASE_BODY_BYTES,
            "Release payload is too large"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn fetch_github_release(
    client: &reqwest::Client,
    api_url: &str,
    current_raw: &str,
) -> anyhow::Result<GithubUpdateStatus> {
    let response = client
        .get(api_url)
        .header(reqwest::header::USER_AGENT, "SignalField-Updater")
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|err| {
            eprintln!(
                "[SignalField Update] GitHub request failed (current={current_raw}): {err}"
            );
            err
        })?;
    let status = response.status();
    if !status.is_success() {
        eprintln!(
            "[SignalField Update] GitHub API returned HTTP {status} for {api_url} (current={current_raw})"
        );
        anyhow::bail!("GitHub API returned HTTP {status}");
    }
    let body = read_bounded_body(response).await?;
    let parsed = parse_github_release(&body, current_raw).map_err(|err| {
        eprintln!(
            "[SignalField Update] Failed to parse GitHub release JSON (status={status}, current={current_raw}): {err}"
        );
        err
    })?;
    println!(
        "[SignalField Update] GitHub HTTP {status} | current={current_raw} | latest={} | update_available={}",
        parsed.latest_version, parsed.update_available
    );
    Ok(parsed)
}

async fn refresh_github_update(app: &AppHandle, client: &reqwest::Client) -> Option<GithubUpdateStatus> {
    let current = env!("CARGO_PKG_VERSION");
    let status = fetch_github_release(client, GITHUB_RELEASES_API_URL, current)
        .await
        .ok()?;
    let updates = app.state::<Updates>();
    *updates.github.lock().unwrap() = Some(status.clone());
    let _ = app.emit_to("main", "github-update-status", &status);
    Some(status)
}

fn build_update_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .https_only(true)
        .build()
        .ok()
}

pub fn start(app: AppHandle) {
    let github_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(client) = build_update_client() else {
            return;
        };
        tokio::time::sleep(GITHUB_STARTUP_DELAY).await;
        loop {
            let _ = refresh_github_update(&github_app, &client).await;
            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    });

    let Some(endpoint) = https_url(UPDATE_MANIFEST_URL) else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        let Some(client) = build_update_client() else {
            return;
        };
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            if let Ok(pending) = check(&app, &client, &endpoint).await {
                let updates = app.state::<Updates>();
                *updates.pending.lock().unwrap() = pending;
                let _ = app.emit_to("main", "update-status", updates.status());
            }
            tokio::time::sleep(CHECK_INTERVAL).await;
        }
    });
}

async fn check(
    app: &AppHandle,
    client: &reqwest::Client,
    endpoint: &reqwest::Url,
) -> anyhow::Result<Option<Pending>> {
    let mut response = client
        .get(endpoint.clone())
        .send()
        .await?
        .error_for_status()?;
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(None);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            body.len() + chunk.len() <= 256 * 1024,
            "Update manifest is too large"
        );
        body.extend_from_slice(&chunk);
    }
    let manifest: Manifest = serde_json::from_slice(&body)?;
    let current = &app.package_info().version;
    anyhow::ensure!(
        manifest
            .min_version
            .as_ref()
            .is_none_or(|min| !min.cmp_precedence(&manifest.version).is_gt()),
        "Update minimum exceeds the published version"
    );
    if !current.cmp_precedence(&manifest.version).is_lt() {
        return Ok(None);
    }
    let state = if manifest
        .min_version
        .as_ref()
        .is_some_and(|min| current.cmp_precedence(min).is_lt())
    {
        "required"
    } else {
        "available"
    };
    let signed = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|config| config.get("pubkey"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|key| !key.trim().is_empty());
    let installer = if signed {
        let Some(update) = app
            .updater_builder()
            .endpoints(vec![endpoint.clone()])?
            .timeout(REQUEST_TIMEOUT)
            .build()?
            .check()
            .await?
        else {
            return Ok(None);
        };
        anyhow::ensure!(
            Version::parse(&update.version)? == manifest.version,
            "Update manifest changed during the check"
        );
        Installer::Signed(Box::new(update))
    } else {
        Installer::Browser(
            manifest
                .url
                .as_deref()
                .and_then(https_url)
                .ok_or_else(|| anyhow::anyhow!("Missing HTTPS installer link"))?,
        )
    };
    Ok(Some(Pending {
        status: UpdateStatus {
            state,
            version: Some(manifest.version.to_string()),
        },
        installer,
    }))
}

#[tauri::command]
pub async fn check_github_update(
    app: AppHandle,
    window: tauri::WebviewWindow,
    updates: State<'_, Updates>,
    force: Option<bool>,
) -> Result<GithubUpdateStatus, String> {
    if window.label() != "main" {
        return Err("Updates are available from the main window.".into());
    }
    if !force.unwrap_or(false) {
        if let Some(cached) = updates.github.lock().unwrap().clone() {
            return Ok(cached);
        }
    }
    let current = env!("CARGO_PKG_VERSION");
    let fallback = GithubUpdateStatus::up_to_date(current);
    let Some(client) = build_update_client() else {
        eprintln!("[SignalField Update] Failed to build reqwest client (current={current})");
        return Ok(fallback);
    };
    Ok(refresh_github_update(&app, &client)
        .await
        .unwrap_or(fallback))
}

#[tauri::command]
pub fn update_status(
    window: tauri::WebviewWindow,
    updates: State<'_, Updates>,
) -> Result<UpdateStatus, String> {
    if window.label() != "main" {
        return Err("Updates are available from the main window.".into());
    }
    Ok(updates.status())
}

#[tauri::command]
pub async fn apply_update(
    app: AppHandle,
    window: tauri::WebviewWindow,
    updates: State<'_, Updates>,
    progress: Channel<Option<u8>>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Updates are available from the main window.".into());
    }
    let _install = updates
        .install
        .try_lock()
        .map_err(|_| "An update is already in progress.")?;
    let installer = updates
        .pending
        .lock()
        .unwrap()
        .as_ref()
        .map(|pending| pending.installer.clone())
        .ok_or("No update available.")?;
    match installer {
        Installer::Browser(url) => app
            .opener()
            .open_url(url.as_str(), None::<&str>)
            .map_err(|e| e.to_string()),
        Installer::Signed(update) => {
            let _ = progress.send(None);
            let mut bytes = 0u64;
            let mut last = None;
            update
                .download_and_install(
                    |length, total| {
                        bytes = bytes.saturating_add(length as u64);
                        let next = total
                            .filter(|total| *total > 0)
                            .map(|total| (bytes.saturating_mul(100) / total).min(100) as u8);
                        if next != last {
                            last = next;
                            let _ = progress.send(next);
                        }
                    },
                    || {
                        let _ = progress.send(Some(100));
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            #[cfg(not(windows))]
            app.restart();
            #[cfg(windows)]
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_newer_github_release_and_strips_leading_v() {
        let body = br#"{"tag_name":"v1.0.1","html_url":"https://github.com/swarit20/SignalField/releases/tag/v1.0.1"}"#;
        let status = parse_github_release(body, "1.0.0").unwrap();
        assert!(status.update_available);
        assert_eq!(status.latest_version, "1.0.1");
        assert_eq!(
            status.release_url,
            "https://github.com/swarit20/SignalField/releases/tag/v1.0.1"
        );
    }

    #[test]
    fn compares_older_patch_against_new_major_release() {
        let body = br#"{"tag_name":"v1.0.0","html_url":"https://github.com/swarit20/SignalField/releases/tag/v1.0.0"}"#;
        let status = parse_github_release(body, "0.1.26").unwrap();
        assert!(status.update_available);
        assert_eq!(status.latest_version, "1.0.0");
    }

    #[test]
    fn reports_up_to_date_when_remote_tag_matches_or_is_older() {
        let same = parse_github_release(br#"{"tag_name":"v1.0.0"}"#, "1.0.0").unwrap();
        assert!(!same.update_available);
        assert_eq!(same.latest_version, "1.0.0");
        assert_eq!(same.release_url, LATEST_RELEASE_URL);

        let older = parse_github_release(br#"{"tag_name":"0.9.5"}"#, "1.0.0").unwrap();
        assert!(!older.update_available);
        assert_eq!(older.latest_version, "0.9.5");
    }

    #[test]
    fn falls_back_if_html_url_points_outside_repo_releases() {
        let body = br#"{"tag_name":"v1.1.0","html_url":"https://evil.example/payload.exe"}"#;
        let status = parse_github_release(body, "1.0.0").unwrap();
        assert!(status.update_available);
        assert_eq!(status.release_url, LATEST_RELEASE_URL);
    }

    #[tokio::test]
    #[ignore = "live network check against GitHub Releases API"]
    async fn live_github_release_check() {
        let client = build_update_client().expect("build_update_client");
        let status = fetch_github_release(&client, GITHUB_RELEASES_API_URL, env!("CARGO_PKG_VERSION"))
            .await
            .expect("live GitHub release fetch");
        assert!(!status.latest_version.is_empty());
    }
}
