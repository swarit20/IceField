use semver::Version;
use serde::{Deserialize, Serialize};
use std::{sync::Mutex, time::Duration};
use tauri::{ipc::Channel, AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::{Update, UpdaterExt};

pub const UPDATE_MANIFEST_URL: &str = "PLACEHOLDER FOR GITHUB PAGE";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Clone, Serialize)]
pub struct UpdateStatus {
    state: &'static str,
    version: Option<String>,
}

#[derive(Deserialize)]
struct Manifest {
    version: Version,
    min_version: Option<Version>,
    url: Option<String>,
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

pub fn start(app: AppHandle) {
    let Some(endpoint) = https_url(UPDATE_MANIFEST_URL) else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        let Ok(client) = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .https_only(true)
            .build()
        else {
            return;
        };
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            if let Ok(pending) = check(&app, &client, &endpoint).await {
                let updates = app.state::<Updates>();
                *updates.pending.lock().unwrap() = pending;
                let _ = app.emit_to("main", "update-status", updates.status());
            }
            tokio::time::sleep(Duration::from_secs(6 * 60 * 60)).await;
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
