use semver::Version;
use serde::{Deserialize, Serialize};
use std::{sync::Mutex, time::Duration};
use tauri::{ipc::Channel, AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::{Update, UpdaterExt};

pub const UPDATE_MANIFEST_URL: &str = "PLACEHOLDER FOR GITHUB PAGE";
pub const GITHUB_RELEASES_API_URL: &str =
    "https://api.github.com/repos/swarit20/SignalField/releases/latest";
pub const LATEST_RELEASE_URL: &str = "https://github.com/swarit20/SignalField/releases/latest";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_RELEASE_BODY_BYTES: usize = 256 * 1024;

#[derive(Clone, Serialize)]
pub struct UpdateStatus {
    state: &'static str,
    version: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GithubUpdateStatus {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub release_url: String,
    pub source: String,
    pub error: Option<String>,
}

impl GithubUpdateStatus {
    fn error_status(current: &str, reason: String) -> Self {
        Self {
            current_version: current.to_owned(),
            latest_version: None,
            update_available: false,
            release_url: LATEST_RELEASE_URL.to_string(),
            source: "error".to_string(),
            error: Some(reason),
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
            || (url
                .path()
                .starts_with("/swarit20/SignalField/releases/tag/")
                && !url.path().contains("..")))
}

fn safe_github_release_url(raw: Option<&str>) -> String {
    raw.and_then(https_url)
        .filter(is_repo_release_url)
        .map(String::from)
        .unwrap_or_else(|| LATEST_RELEASE_URL.to_string())
}

fn parse_semver_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let raw = raw.trim();
    let version = Version::parse(raw.strip_prefix(['v', 'V']).unwrap_or(raw)).ok()?;
    Some((version.major, version.minor, version.patch))
}

pub(crate) fn is_newer_version(current_raw: &str, latest_raw: &str) -> bool {
    let Some(current) = parse_semver_tuple(current_raw) else {
        return false;
    };
    let Some(latest) = parse_semver_tuple(latest_raw) else {
        return false;
    };
    latest > current
}

pub(crate) fn extract_tag_from_redirect_url(raw_url: &str) -> Option<String> {
    let url = https_url(raw_url)?;
    if url.origin().ascii_serialization() != "https://github.com" {
        return None;
    }
    let raw_tag = url
        .path()
        .strip_prefix("/swarit20/SignalField/releases/tag/")?
        .trim_matches('/');
    if raw_tag.is_empty() || raw_tag.contains('/') || raw_tag.contains("..") {
        return None;
    }
    let (maj, min, pat) = parse_semver_tuple(raw_tag)?;
    Some(format!("{maj}.{min}.{pat}"))
}

fn build_status(
    current_raw: &str,
    latest_tag: &str,
    release_url: Option<&str>,
    source: &str,
) -> anyhow::Result<GithubUpdateStatus> {
    anyhow::ensure!(
        parse_semver_tuple(latest_tag).is_some(),
        "Invalid GitHub release tag"
    );
    Ok(GithubUpdateStatus {
        current_version: current_raw.to_owned(),
        latest_version: Some(latest_tag.to_owned()),
        update_available: is_newer_version(current_raw, latest_tag),
        release_url: safe_github_release_url(release_url),
        source: source.to_string(),
        error: None,
    })
}

fn parse_github_release(body: &[u8], current_raw: &str) -> anyhow::Result<GithubUpdateStatus> {
    let payload: GithubReleasePayload = serde_json::from_slice(body)?;
    build_status(
        current_raw,
        &payload.tag_name,
        payload.html_url.as_deref(),
        "github_api",
    )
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

async fn fetch_github_release_api(
    client: &reqwest::Client,
    api_url: &str,
    current_raw: &str,
) -> anyhow::Result<GithubUpdateStatus> {
    let response = client
        .get(api_url)
        .header(reqwest::header::USER_AGENT, "SignalField-Updater")
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        anyhow::bail!("GitHub API rate-limited (HTTP {status})");
    }
    if !status.is_success() {
        anyhow::bail!("GitHub API returned HTTP {status}");
    }
    let body = read_bounded_body(response).await?;
    parse_github_release(&body, current_raw)
}

async fn fetch_github_release_redirect(
    client: &reqwest::Client,
    latest_url: &str,
    current_raw: &str,
) -> anyhow::Result<GithubUpdateStatus> {
    let response = client
        .get(latest_url)
        .header(reqwest::header::USER_AGENT, "SignalField-Updater")
        .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml")
        .send()
        .await?;
    let response = response.error_for_status()?;
    let final_url = response.url();
    anyhow::ensure!(
        extract_tag_from_redirect_url(final_url.as_str()).is_some()
            && is_repo_release_url(final_url),
        "GitHub did not redirect to a valid release tag"
    );
    let tag = final_url.path().rsplit('/').next().unwrap_or_default();
    build_status(
        current_raw,
        tag,
        Some(final_url.as_str()),
        "github_redirect",
    )
}

async fn fetch_github_release(
    client: &reqwest::Client,
    api_url: &str,
    redirect_url: &str,
    current_raw: &str,
) -> GithubUpdateStatus {
    match fetch_github_release_api(client, api_url, current_raw).await {
        Ok(status) => status,
        Err(api_error) => {
            match fetch_github_release_redirect(client, redirect_url, current_raw).await {
                Ok(status) => status,
                Err(error) => GithubUpdateStatus::error_status(
                    current_raw,
                    format!("{api_error}; fallback: {error}"),
                ),
            }
        }
    }
}

fn build_update_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .ok()
}

pub fn start(app: AppHandle) {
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
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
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
pub fn installed_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[tauri::command]
pub async fn check_github_update(
    window: tauri::WebviewWindow,
) -> Result<GithubUpdateStatus, String> {
    if window.label() != "main" {
        return Err("Updates are available from the main window.".into());
    }
    let current = installed_version();
    let Some(client) = build_update_client() else {
        return Ok(GithubUpdateStatus::error_status(
            current,
            "Could not initialize the update check.".into(),
        ));
    };
    Ok(fetch_github_release(
        &client,
        GITHUB_RELEASES_API_URL,
        LATEST_RELEASE_URL,
        current,
    )
    .await)
}

#[tauri::command]
pub fn open_release_url(app: AppHandle, url: String) -> Result<(), String> {
    let url = https_url(&url)
        .filter(|url| {
            url.as_str()
                .starts_with("https://github.com/swarit20/SignalField/")
        })
        .filter(is_repo_release_url)
        .ok_or("Invalid SignalField release URL.")?;
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|error| error.to_string())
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
        assert_eq!(status.latest_version.as_deref(), Some("v1.0.1"));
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
        assert_eq!(status.latest_version.as_deref(), Some("v1.0.0"));
    }

    #[test]
    fn reports_up_to_date_when_remote_tag_matches_or_is_older() {
        let same = parse_github_release(br#"{"tag_name":"v1.0.0"}"#, "1.0.0").unwrap();
        assert!(!same.update_available);
        assert_eq!(same.latest_version.as_deref(), Some("v1.0.0"));
        assert_eq!(same.release_url, LATEST_RELEASE_URL);

        let older = parse_github_release(br#"{"tag_name":"0.9.5"}"#, "1.0.0").unwrap();
        assert!(!older.update_available);
        assert_eq!(older.latest_version.as_deref(), Some("0.9.5"));
    }

    #[test]
    fn falls_back_if_html_url_points_outside_repo_releases() {
        let body = br#"{"tag_name":"v1.1.0","html_url":"https://evil.example/payload.exe"}"#;
        let status = parse_github_release(body, "1.0.0").unwrap();
        assert!(status.update_available);
        assert_eq!(status.release_url, LATEST_RELEASE_URL);
    }

    #[test]
    fn enforces_strict_semver_comparison_and_redirect_tag_parsing() {
        assert!(is_newer_version("1.0.3", "v1.0.4"));
        assert!(!is_newer_version("1.0.4", "V1.0.4-rc.1"));
        assert!(!is_newer_version("1.0.4", "2.0"));
        assert!(!is_newer_version("1.0.4", "2.0.0.1"));
        assert!(!is_newer_version("1.0.4", "v1.0.4"));
        assert!(is_newer_version("1.0.4", "v1.0.5"));
        assert!(!is_newer_version("1.0.5", "v1.0.4"));

        assert_eq!(
            extract_tag_from_redirect_url(
                "https://github.com/swarit20/SignalField/releases/tag/v1.0.5"
            )
            .as_deref(),
            Some("1.0.5")
        );
        assert_eq!(
            extract_tag_from_redirect_url(
                "https://evil.example/swarit20/SignalField/releases/tag/v1.0.4"
            ),
            None
        );

        let same_json = parse_github_release(br#"{"tag_name":"v1.0.4"}"#, "1.0.4").unwrap();
        assert_eq!(same_json.current_version, "1.0.4");
        assert_eq!(same_json.latest_version.as_deref(), Some("v1.0.4"));
        assert!(!same_json.update_available);
        assert_eq!(same_json.source, "github_api");
        assert_eq!(same_json.error, None);
    }

    #[tokio::test]
    #[ignore = "live network check against GitHub Releases API"]
    async fn live_github_release_check() {
        let client = build_update_client().expect("build_update_client");
        let current = env!("CARGO_PKG_VERSION");
        let status = fetch_github_release(
            &client,
            GITHUB_RELEASES_API_URL,
            LATEST_RELEASE_URL,
            current,
        )
        .await;
        assert!(
            status.error.is_none(),
            "unexpected error: {:?}",
            status.error
        );
        assert!(status.latest_version.is_some());

        let redirect_status = fetch_github_release_redirect(&client, LATEST_RELEASE_URL, current)
            .await
            .expect("live GitHub redirect fallback fetch");
        assert_eq!(redirect_status.source, "github_redirect");
        assert_eq!(redirect_status.latest_version, status.latest_version);
        assert_eq!(redirect_status.update_available, status.update_available);
    }
}
