use crate::engine::{
    http::Session,
    quota::{Policy, Usage},
    Engine, Entry,
};
use tauri::{Manager, State};
fn is_allowed_external_page(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && (crate::updates::is_repo_release_url(url) || crate::resolvers::is_landing_link(url.as_str()))
}

#[tauri::command]
pub fn open_challenge_page(app: tauri::AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let url = crate::engine::http::parse_url(&url).map_err(report)?;
    if !is_allowed_external_page(&url) {
        return Err("Unsupported external page".into());
    }
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|e| e.to_string())
}
fn report(e: anyhow::Error) -> String {
    format!("{e:#}")
}
#[tauri::command]
pub async fn transfers(e: State<'_, Engine>) -> Result<Vec<Entry>, String> {
    e.list().await.map_err(report)
}
#[tauri::command]
pub async fn start_download(
    app: tauri::AppHandle,
    e: State<'_, Engine>,
    url: String,
    name: Option<String>,
    queued: Option<bool>,
    connections: i64,
    budget: Option<i64>,
) -> Result<i64, String> {
    use crate::engine::intake::{submit, Outcome, Request};
    let folder = app
        .path()
        .download_dir()
        .map_err(|e| e.to_string())?
        .join("SignalField");
    let session = Session::default();
    let probe = e.probe(&url, &session).await.map_err(report)?;
    let request = Request {
        url: url.clone(),
        folder,
        name: name.unwrap_or_else(|| probe.name.clone()),
        category: "Auto".into(),
        connections,
        budget,
        sha256: None,
        queued: queued.unwrap_or(false),
        size: probe.length,
    };
    match submit(&e, &request, &probe, session, "check", None)
        .await
        .map_err(report)?
    {
        Outcome::Duplicate { .. } => {
            crate::intake::open_intake(app, url).await?;
            Err("Choose how to handle the duplicate in New download.".into())
        }
        Outcome::Accepted { id, started } => {
            if started {
                if let Err(reason) = crate::dashboard::open_hud(app.clone(), id).await {
                    use tauri_plugin_notification::NotificationExt;
                    let _ = app
                        .notification()
                        .builder()
                        .title("Download started")
                        .body(reason)
                        .show();
                }
            }
            Ok(id)
        }
    }
}
#[tauri::command]
pub async fn transfer_action(
    e: State<'_, Engine>,
    yt: State<'_, crate::youtube::YoutubeState>,
    id: i64,
    action: String,
    url: Option<String>,
    budget: Option<i64>,
) -> Result<(), String> {
    if action == "pause" && yt.cancel(id).await {
        let _control = e.control.lock().await;
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        sqlx::query("UPDATE downloads SET status='paused', error=NULL, updated_ms=? WHERE id=? AND status IN ('active','probing','queued')")
            .bind(ms)
            .bind(id)
            .execute(&e.db)
            .await
            .map_err(|err| err.to_string())?;
        return Ok(());
    }
    let _control = e.control.lock().await;
    match action.as_str() {
        "pause" => {
            e.pause(id).await;
            Ok(())
        }
        "resume" => {
            let source_url: Option<String> =
                sqlx::query_scalar("SELECT source_url FROM downloads WHERE id=?")
                    .bind(id)
                    .fetch_optional(&e.db)
                    .await
                    .map_err(|err| err.to_string())?;
            if source_url
                .as_deref()
                .is_some_and(crate::youtube::is_youtube_url)
            {
                return Err("Restart paused YouTube downloads by pasting the link again.".into());
            }
            e.start(id).await.map_err(report)
        }
        "refresh" => e
            .refresh(
                id,
                url.as_deref().ok_or("New URL is required")?,
                Session::default(),
            )
            .await
            .map_err(report),
        "budget" => {
            if budget.is_some_and(|n| n < 0) {
                return Err("Budget cannot be negative".into());
            }
            e.pause(id).await;
            sqlx::query("UPDATE downloads SET budget_bytes=? WHERE id=?")
                .bind(budget)
                .bind(id)
                .execute(&e.db)
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        _ => Err("Unknown transfer action".into()),
    }
}
#[tauri::command]
pub async fn quota_usage(e: State<'_, Engine>) -> Result<Usage, String> {
    e.usage().await.map_err(report)
}
#[tauri::command]
pub async fn quota_settings(
    e: State<'_, Engine>,
    policy: Option<Policy>,
    reset: bool,
    top_up: Option<i64>,
    lift: bool,
) -> Result<(), String> {
    let _control = e.control.lock().await;
    e.adjust(policy, reset, top_up, lift).await.map_err(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_latest_release_page_and_blocks_arbitrary_urls() {
        let release =
            crate::engine::http::parse_url("https://github.com/swarit20/SignalField/releases/latest")
                .unwrap();
        assert!(is_allowed_external_page(&release));

        let tag_release =
            crate::engine::http::parse_url("https://github.com/swarit20/SignalField/releases/tag/v1.0.1")
                .unwrap();
        assert!(is_allowed_external_page(&tag_release));

        let other_repo =
            crate::engine::http::parse_url("https://github.com/other/repo/releases/latest")
                .unwrap();
        assert!(!is_allowed_external_page(&other_repo));

        let placeholder = crate::engine::http::parse_url("https://www.google.com/").unwrap();
        assert!(!is_allowed_external_page(&placeholder));

        let http_release =
            crate::engine::http::parse_url("http://github.com/swarit20/SignalField/releases/latest")
                .unwrap();
        assert!(!is_allowed_external_page(&http_release));
    }
}
