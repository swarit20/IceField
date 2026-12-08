use crate::engine::Engine;
#[cfg(windows)]
use anyhow::Context;
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_notification::NotificationExt;
type Reply<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
#[derive(Serialize, Deserialize, sqlx::FromRow, Clone)]
pub struct Options {
    pub auto_open: bool,
    pub reveal: bool,
    pub extract: bool,
    pub chime: bool,
    pub power: String,
    pub expected_hash: String,
}
#[derive(Serialize, sqlx::FromRow)]
pub struct Segment {
    download_id: i64,
    id: i64,
    start_byte: i64,
    end_byte: i64,
    next_byte: i64,
    worker: Option<i64>,
    receiving: Option<bool>,
}
#[derive(Serialize, sqlx::FromRow)]
pub struct Item {
    pub id: i64,
    queue_hidden: bool,
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    youtube_progress: Option<crate::youtube::QueueProgress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    site_domain: Option<String>,
    display_name: String,
    category: Option<String>,
    status: String,
    total_bytes: Option<i64>,
    downloaded: i64,
    connections: i64,
    error: Option<String>,
    budget_bytes: Option<i64>,
    charged_bytes: i64,
    interrupted_bytes: i64,
    accepts_ranges: Option<bool>,
    connection_mode: Option<String>,
    auto_connections: bool,
    av_status: String,
    av_engine: String,
    av_details: String,
    active_ms: i64,
    created_ms: i64,
    updated_ms: i64,
    source_url: String,
    destination_path: String,
    #[sqlx(flatten)]
    options: Options,
}
#[derive(Clone, Serialize)]
pub struct Countdown {
    id: i64,
    action: String,
    deadline: u64,
}
#[derive(Default)]
pub struct Pending(Mutex<Option<Countdown>>);
pub const DOWNLOAD_POPUP_LABEL: &str = "download-popup";
#[derive(Default)]
pub struct PopupPinned(pub std::sync::Mutex<std::collections::BTreeSet<i64>>);
#[derive(Serialize)]
pub struct Snapshot {
    packages: Vec<crate::packages::DownloadPackage>,
    items: Vec<Item>,
    segments: Vec<Segment>,
    usage: crate::engine::quota::Usage,
    free: Option<u64>,
    free_label: Option<String>,
    save_dir: Option<String>,
    countdown: Option<Countdown>,
}
fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
#[tauri::command]
pub async fn dashboard(
    app: tauri::AppHandle,
    e: State<'_, Engine>,
    pending: State<'_, Pending>,
    download_id: Option<i64>,
) -> Reply<Snapshot> {
    let mut tx = e.db.begin().await.map_err(err)?;
    let item_select = "SELECT d.*,COALESCE((SELECT SUM(next_byte-start_byte) FROM chunks WHERE download_id=d.id),0) AS downloaded, COALESCE((SELECT SUM(bytes) FROM interrupted_reservations WHERE download_id=d.id),0) AS interrupted_bytes FROM downloads d";
    let mut items: Vec<Item> = if let Some(id) = download_id {
        sqlx::query_as(&format!("{item_select} WHERE d.id=?")).bind(id).fetch_all(&mut *tx).await
    } else {
        sqlx::query_as(&format!("{item_select} ORDER BY id DESC")).fetch_all(&mut *tx).await
    }.map_err(err)?;
    let segment_select = "SELECT c.download_id,c.id,c.start_byte,c.end_byte,c.next_byte,l.worker,l.receiving FROM chunks c LEFT JOIN leases l ON l.chunk_id=c.id";
    let segments = if let Some(id) = download_id {
        sqlx::query_as(&format!("{segment_select} WHERE c.download_id=? ORDER BY c.start_byte")).bind(id).fetch_all(&mut *tx).await
    } else {
        sqlx::query_as(&format!("{segment_select} ORDER BY c.download_id,c.start_byte")).fetch_all(&mut *tx).await
    }.map_err(err)?;
    let packages = if download_id.is_some() { Vec::new() } else { crate::packages::snapshot(&mut tx, &app.state::<crate::packages::PackageRates>()).await.map_err(err)? };
    tx.commit().await.map_err(err)?;
    let youtube = app.state::<crate::youtube::YoutubeState>().progress();
    for item in &mut items {
        if item.status == "active" {
            if let Some(progress) = youtube.get(&item.id) {
                item.downloaded = progress.received as i64;
                item.total_bytes = progress.total.map(|total| total as i64);
                item.youtube_progress = Some(*progress);
            }
        }
    }
    let save_dir_path = crate::space::configured_save_dir(&app, &e.db).await;
    let free = crate::space::available_for_save_dir(&save_dir_path).ok();
    let free_label = free.map(crate::space::format_free_space_binary);
    let save_dir = Some(save_dir_path.to_string_lossy().into_owned());
    let usage = e.usage().await.map_err(err)?;
    let countdown = pending.0.lock().unwrap().clone();
    Ok(Snapshot {
        packages,
        items,
        segments,
        usage,
        free,
        free_label,
        save_dir,
        countdown,
    })
}
#[tauri::command]
pub async fn clear_queue(e: State<'_, Engine>) -> Reply<()> {
    let mut tx = e.db.begin().await.map_err(err)?;
    sqlx::query("UPDATE downloads SET queue_hidden=1 WHERE queue_hidden=0")
        .execute(&mut *tx).await.map_err(err)?;
    sqlx::query("UPDATE download_packages SET queue_hidden=1 WHERE queue_hidden=0")
        .execute(&mut *tx).await.map_err(err)?;
    tx.commit().await.map_err(err)
}

#[tauri::command]
pub async fn open_hud(app: tauri::AppHandle, id: i64) -> Reply<()> {
    use tauri::Emitter;
    app.state::<PopupPinned>().0.lock().unwrap().insert(id);
    let _ = app.emit("download-popup-focus", id);
    let _ = app.emit("dashboard-changed", ());
    if let Some(w) = app.get_webview_window(DOWNLOAD_POPUP_LABEL) {
        if !w.is_visible().unwrap_or(false) {
            w.show().map_err(err)?;
        }
        w.unminimize().map_err(err)?;
        return w.set_focus().map_err(err);
    }
    hud_window(
        app,
        DOWNLOAD_POPUP_LABEL.to_string(),
        format!("index.html?hud=active&focus={id}"),
    )
}

#[tauri::command]
pub fn popup_pinned_ids(pinned: State<'_, PopupPinned>) -> Vec<i64> {
    pinned.0.lock().unwrap().iter().copied().collect()
}

#[tauri::command]
pub fn dismiss_popup_item(pinned: State<'_, PopupPinned>, id: i64) {
    pinned.0.lock().unwrap().remove(&id);
}

#[tauri::command]
pub fn clear_popup_pinned(pinned: State<'_, PopupPinned>) {
    pinned.0.lock().unwrap().clear();
}

#[tauri::command]
pub fn resize_download_popup(window: tauri::WebviewWindow, width: f64, height: f64) -> Reply<()> {
    if !width.is_finite() || !height.is_finite() {
        return Err("Invalid popup size".into());
    }
    let monitor = match window.current_monitor().map_err(err)? {
        Some(m) => Some(m),
        None => window.primary_monitor().map_err(err)?,
    };
    let Some(monitor) = monitor else {
        let target_h = height.ceil().clamp(52.0, 720.0);
        let target_w = width.ceil().clamp(175.0, 1280.0);
        return window
            .set_size(tauri::Size::Logical(tauri::LogicalSize::new(
                target_w, target_h,
            )))
            .map_err(err);
    };
    let scale = monitor.scale_factor().max(0.5);
    let area = monitor.work_area();
    let work_x = area.position.x as f64 / scale;
    let work_y = area.position.y as f64 / scale;
    let work_w = area.size.width as f64 / scale;
    let work_h = area.size.height as f64 / scale;
    let max_h = (work_h * 0.75).max(220.0);
    let target_h = height.ceil().clamp(52.0, max_h);
    let target_w = width.ceil().clamp(175.0, (work_w - 16.0).max(188.0));
    let outer = window.outer_position().map_err(err)?;
    let pos_x = outer.x as f64 / scale;
    let pos_y = outer.y as f64 / scale;
    window
        .set_size(tauri::Size::Logical(tauri::LogicalSize::new(
            target_w, target_h,
        )))
        .map_err(err)?;
    let overflow_right = pos_x + target_w > work_x + work_w - 8.0;
    let overflow_bottom = pos_y + target_h > work_y + work_h - 8.0;
    if overflow_right || overflow_bottom {
        let new_x = if overflow_right {
            (work_x + work_w - 8.0 - target_w).max(work_x + 8.0)
        } else {
            pos_x
        };
        let new_y = if overflow_bottom {
            (work_y + work_h - 8.0 - target_h).max(work_y + 8.0)
        } else {
            pos_y
        };
        window
            .set_position(tauri::Position::Logical(tauri::LogicalPosition::new(
                new_x, new_y,
            )))
            .map_err(err)?;
    }
    Ok(())
}

pub(crate) fn hud_window(app: tauri::AppHandle, label: String, route: String) -> Reply<()> {
    if let Some(w) = app.get_webview_window(&label) {
        if !w.is_visible().unwrap_or(false) {
            w.show().map_err(err)?;
        }
        w.unminimize().map_err(err)?;
        return w.set_focus().map_err(err);
    }
    let (width, height) = if label.starts_with("hud-package-") {
        (440., 360.)
    } else if label == DOWNLOAD_POPUP_LABEL {
        (388., 235.)
    } else {
        (380., 235.)
    };
    let mut builder = WebviewWindowBuilder::new(&app, &label, WebviewUrl::App(route.into()))
        .title("SignalField · Transfer HUD")
        .inner_size(width, height)
        .min_inner_size(175., 52.)
        .decorations(false)
        .transparent(true)
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .shadow(false)
        .always_on_top(true)
        .visible(false)
        .resizable(false);
    if let Some(profile) = crate::webview_profile(&app) {
        builder = builder.data_directory(profile);
    }
    builder.build().map_err(err)?;
    Ok(())
}
#[tauri::command]
pub async fn save_options(e: State<'_, Engine>, id: i64, options: Options) -> Reply<()> {
    let _control = e.control.lock().await;
    if !["none", "close", "sleep", "shutdown"].contains(&options.power.as_str()) {
        return Err("Invalid power action".into());
    }
    let hash = options.expected_hash.trim().to_ascii_lowercase();
    if !hash.is_empty()
        && (![32, 64].contains(&hash.len()) || !hash.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Enter a 32-digit MD5 or 64-digit SHA-256 digest".into());
    }
    let n=sqlx::query("UPDATE downloads SET auto_open=?,reveal=?,extract=?,chime=?,power=?,expected_hash=? WHERE id=? AND status NOT IN ('verifying','completed') AND (connection_mode IS NOT 'sha256' OR expected_hash=?)").bind(options.auto_open).bind(options.reveal).bind(options.extract).bind(options.chime).bind(options.power).bind(&hash).bind(id).bind(&hash).execute(&e.db).await.map_err(err)?.rows_affected();
    if n == 0 {
        return Err("The transfer has finished or its required SHA-256 checksum changed.".into());
    }
    Ok(())
}
pub fn verify(path: &Path, expected: &str) -> Result<()> {
    use sha2::Digest;
    use std::io::Read;
    if expected.is_empty() {
        return Ok(());
    }
    let mut file = std::fs::File::open(path)?;
    let mut buffer = vec![0; 256 * 1024];
    let mut sha = sha2::Sha256::new();
    let mut md = md5::Md5::new();
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        if expected.len() == 32 {
            md.update(&buffer[..n])
        } else {
            sha.update(&buffer[..n])
        }
    }
    let digest = if expected.len() == 32 {
        format!("{:x}", md.finalize())
    } else {
        format!("{:x}", sha.finalize())
    };
    ensure!(digest == expected, "Integrity mismatch. Computed {digest}.");
    Ok(())
}
#[tauri::command]
pub async fn tune(
    e: State<'_, Engine>,
    id: i64,
    connections: i64,
    budget: Option<i64>,
    folder: String,
) -> Reply<()> {
    let _control = e.control.lock().await;
    if ![4, 8, 16, 32, -8, -16, -32].contains(&connections) || budget.is_some_and(|b| b < 0) {
        return Err("Invalid transfer settings".into());
    }
    let (active, current_connections, current_budget): (bool, i64, Option<i64>) =
        sqlx::query_as("SELECT status='active',CASE WHEN auto_connections THEN -connections ELSE connections END,budget_bytes FROM downloads WHERE id=?")
            .bind(id)
            .fetch_one(&e.db)
            .await
            .map_err(err)?;
    if folder.trim().is_empty() && connections == current_connections && budget == current_budget {
        return Ok(());
    }
    if !folder.trim().is_empty() {
        let path = Path::new(folder.trim());
        if !path.is_absolute() || !tokio::fs::metadata(path).await.is_ok_and(|f| f.is_dir()) {
            return Err("Enter an existing absolute folder path".into());
        }
    }
    e.pause(id).await;
    let (name, part, dest, status): (String, String, String, String) = sqlx::query_as(
        "SELECT display_name,part_path,destination_path,status FROM downloads WHERE id=?",
    )
    .bind(id)
    .fetch_one(&e.db)
    .await
    .map_err(err)?;
    if matches!(status.as_str(), "completed" | "deleted_threat") {
        return Err("Transfer already completed".into());
    }
    let mut target = PathBuf::from(dest);
    let old = PathBuf::from(part);
    let mut new_part = old.clone();
    if !folder.trim().is_empty() {
        let dir = PathBuf::from(folder.trim());
        if !dir.is_absolute() {
            return Err("Enter an absolute folder path".into());
        }
        let dir = tokio::fs::canonicalize(dir).await.map_err(err)?;
        let next = dir.join(&name);
        if next != target {
            if next.exists() {
                return Err("File exists in destination folder".into());
            }
            new_part = dir.join(format!("{name}.part"));
            let mut out = tokio::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&new_part)
                .await
                .map_err(err)?;
            let copy = async {
                let mut input = tokio::fs::File::open(&old).await?;
                tokio::io::copy(&mut input, &mut out).await?;
                out.sync_all().await
            }
            .await;
            drop(out);
            if let Err(e) = copy {
                let _ = tokio::fs::remove_file(&new_part).await;
                return Err(err(e));
            }
            target = next
        }
    }
    let update=sqlx::query("UPDATE downloads SET auto_connections=?,connections=?,budget_bytes=?,part_path=?,replace_stamp=CASE WHEN destination_path=? THEN replace_stamp ELSE NULL END,destination_path=? WHERE id=?").bind(connections<0).bind(connections.abs()).bind(budget).bind(new_part.to_string_lossy().as_ref()).bind(target.to_string_lossy().as_ref()).bind(target.to_string_lossy().as_ref()).bind(id).execute(&e.db).await;
    if let Err(e) = update {
        if new_part != old {
            let _ = tokio::fs::remove_file(new_part).await;
        }
        return Err(err(e));
    }
    if new_part != old {
        tokio::fs::remove_file(old).await.map_err(err)?
    }
    if active {
        e.start(id).await.map_err(err)?
    }
    Ok(())
}
#[tauri::command]
pub async fn cancel_transfer(
    app: tauri::AppHandle,
    e: State<'_, Engine>,
    yt: State<'_, crate::youtube::YoutubeState>,
    id: i64,
) -> Reply<()> {
    remove_transfer(app, e, yt, id, Some(false)).await
}
#[tauri::command]
pub async fn remove_transfer(
    app: tauri::AppHandle,
    e: State<'_, Engine>,
    yt: State<'_, crate::youtube::YoutubeState>,
    id: i64,
    delete_file: Option<bool>,
) -> Reply<()> {
    yt.cancel(id).await;
    {
        let _control = e.control.lock().await;
        remove_transfer_locked(&e, id, delete_file.unwrap_or(false)).await?;
    }
    app.state::<PopupPinned>().0.lock().unwrap().remove(&id);
    if !app.webview_windows().is_empty() {
        use tauri::Emitter;
        let _ = app.emit("dashboard-changed", ());
    }
    Ok(())
}

pub(crate) async fn remove_transfer_locked(e: &Engine, id: i64, delete_file: bool) -> Reply<()> {
    e.pause(id).await;
    let row: Option<(String, String, String)> =
        sqlx::query_as("SELECT status,part_path,destination_path FROM downloads WHERE id=?")
            .bind(id)
            .fetch_optional(&e.db)
            .await
            .map_err(err)?;
    let Some((status, part, dest)) = row else {
        return Ok(());
    };
    let finished = matches!(status.as_str(), "completed" | "deleted_threat");
    if !finished {
        match tokio::fs::remove_file(&part).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(e)),
        }
    } else if delete_file && status == "completed" {
        match tokio::fs::remove_file(&dest).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(e)),
        }
    }
    let credential:Option<String>=sqlx::query_scalar("SELECT credential FROM refreshed_sources WHERE download_id=?").bind(id).fetch_optional(&e.db).await.map_err(err)?.flatten();
    sqlx::query("DELETE FROM downloads WHERE id=?")
        .bind(id)
        .execute(&e.db)
        .await
        .map_err(err)?;
    crate::engine::session_store::forget(credential).await;
    Ok(())
}
#[tauri::command]
pub async fn finished_file(
    window: tauri::WebviewWindow,
    e: State<'_, Engine>,
    id: i64,
    folder: bool,
) -> Reply<()> {
    let (status, dest, part): (String, String, String) =
        sqlx::query_as("SELECT status,destination_path,part_path FROM downloads WHERE id=?")
            .bind(id)
            .fetch_one(&e.db)
            .await
            .map_err(err)?;
    let app = window.app_handle();
    if status != "completed" {
        if !folder {
            return Err("This transfer has not completed yet.".into());
        }
        if window.label() != "main"
            && window.label() != DOWNLOAD_POPUP_LABEL
            && window.label() != format!("hud-{id}")
        {
            return Err("This window belongs to another download.".into());
        }
        use tauri_plugin_opener::OpenerExt;
        let part_path = Path::new(&part);
        let target = if part_path.exists() {
            part_path.to_path_buf()
        } else {
            part_path
                .parent()
                .ok_or_else(|| "Download folder is unavailable.".to_string())?
                .to_path_buf()
        };
        let normalized = crate::completion::shell_path(&target).map_err(err)?;
        return app.opener().reveal_item_in_dir(normalized).map_err(err);
    }
    if !folder {
        let flagged: bool = sqlx::query_scalar(
            "SELECT av_status IN ('threat','scanning') FROM downloads WHERE id=?",
        )
        .bind(id)
        .fetch_one(&e.db)
        .await
        .map_err(err)?;
        if flagged {
            return crate::completion::show(app, id).map_err(err);
        }
    }
    crate::completion::file_action(
        app,
        window.label(),
        &dest,
        if folder { "reveal" } else { "open" },
        false,
    )
    .await
    .map_err(err)
}
#[tauri::command]
pub fn acknowledge_power(window: tauri::WebviewWindow, pending: State<Pending>, id: i64) {
    if (window.label() != DOWNLOAD_POPUP_LABEL
        && window.label() != format!("hud-{id}")
        && window.label() != format!("complete-{id}"))
        || !window.is_visible().unwrap_or(false)
    {
        return;
    }
    if let Some(v) = pending.0.lock().unwrap().as_mut() {
        if v.id == id && v.deadline == 0 {
            v.deadline = millis() + 15000;
        }
    }
}
#[tauri::command]
pub async fn set_speed(e: State<'_, Engine>, bps: Option<i64>) -> Reply<()> {
    let _guard = e.control.lock().await;
    e.set_speed(bps).await.map_err(err)
}
#[tauri::command]
pub fn cancel_power(pending: State<'_, Pending>) {
    *pending.0.lock().unwrap() = None
}
fn extract_archive(file: &Path) -> Result<()> {
    let ext = file
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure!(
        ["zip", "rar", "7z"].contains(&ext.as_str()),
        "Unsupported archive type"
    );
    let folder = file.with_file_name(format!(
        "{} (extracted)",
        file.file_stem().unwrap().to_string_lossy()
    ));
    std::fs::create_dir(&folder)?;
    #[cfg(windows)]
    let tar = PathBuf::from(std::env::var_os("SystemRoot").context("Missing system directory")?)
        .join("System32/tar.exe");
    #[cfg(target_os = "macos")]
    let tar = PathBuf::from("/usr/bin/tar");
    #[cfg(target_os = "linux")]
    let tar = PathBuf::from("bsdtar");
    let mut command = Command::new(tar);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let status = command
        .arg("-xf")
        .arg(file)
        .arg("-C")
        .arg(folder)
        .args(["--no-same-owner", "--no-same-permissions"])
        .status()?;
    ensure!(status.success(), "Archive extraction failed");
    Ok(())
}
pub(crate) fn power(app: &tauri::AppHandle, action: &str) -> Result<()> {
    if action == "close" {
        app.exit(0);
        return Ok(());
    }
    #[cfg(windows)]
    let result = if action == "sleep" {
        #[link(name = "PowrProf")]
        extern "system" {
            fn SetSuspendState(hibernate: u8, force: u8, disable_wake: u8) -> u8;
        }
        ensure!(
            unsafe { SetSuspendState(0, 0, 0) } != 0,
            "Windows refused sleep"
        );
        return Ok(());
    } else {
        use std::os::windows::process::CommandExt;
        Command::new("shutdown.exe")
            .creation_flags(0x08000000)
            .args(["/s", "/t", "0"])
            .status()?
    };
    #[cfg(target_os = "linux")]
    let result = Command::new("systemctl")
        .arg(if action == "sleep" {
            "suspend"
        } else {
            "poweroff"
        })
        .status()?;
    #[cfg(target_os = "macos")]
    let result = if action == "sleep" {
        Command::new("/usr/bin/pmset").arg("sleepnow").status()?
    } else {
        Command::new("/usr/bin/osascript").args(["-e", "tell application \"System Events\" to shut down"]).status()?
    };
    ensure!(
        result.success(),
        "Operating system declined the power action"
    );
    Ok(())
}
#[cfg(windows)]
fn play_chime(_app: &tauri::AppHandle, _path: &Path) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBeep(kind: u32) -> i32;
    }
    unsafe {
        MessageBeep(0x40);
    }
}

#[cfg(not(windows))]
fn play_chime(app: &tauri::AppHandle, path: &Path) {
    let _ = app
        .notification()
        .builder()
        .title("Download complete")
        .body(path.file_name().unwrap_or_default().to_string_lossy())
        .sound("default".to_string())
        .show();
}

pub async fn recover_completions(db: &sqlx::SqlitePool) -> Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("INSERT OR IGNORE INTO completion_queue(download_id) SELECT id FROM downloads WHERE status='completed' AND av_status='scanning'").execute(&mut *tx).await?;
    sqlx::query("UPDATE completion_queue SET recovered=1")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn on_completion(app: &tauri::AppHandle, e: &Engine, id: i64, recovered: bool) -> Result<()> {
    let (file,open,reveal,extract,chime,action):(String,bool,bool,bool,bool,String) = sqlx::query_as(
        "SELECT destination_path,auto_open,reveal,extract,chime,power FROM downloads WHERE id=?"
    ).bind(id).fetch_one(&e.db).await?;
    let path = PathBuf::from(&file);
    let config = crate::antivirus::settings(&e.db).await?;
    let remaining_pinned: Vec<i64> = {
        let state = app.state::<PopupPinned>();
        let mut pinned = state.0.lock().unwrap();
        pinned.remove(&id);
        pinned.iter().copied().collect()
    };
    let remaining_active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM downloads d WHERE d.id != ? AND d.status IN ('active', 'probing', 'verifying') AND NOT EXISTS (SELECT 1 FROM package_parts pp WHERE pp.download_id = d.id)"
    )
    .bind(id)
    .fetch_one(&e.db)
    .await?;
    let mut has_pinned_unfinished = false;
    if !remaining_pinned.is_empty() {
        let placeholders = vec!["?"; remaining_pinned.len()].join(",");
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM downloads WHERE id IN ({placeholders}) AND status NOT IN ('completed', 'deleted_threat'))"
        );
        let mut query = sqlx::query_scalar::<_, bool>(&sql);
        for pinned_id in &remaining_pinned {
            query = query.bind(pinned_id);
        }
        has_pinned_unfinished = query.fetch_one(&e.db).await?;
    }
    if !app.webview_windows().is_empty() {
        use tauri::Emitter;
        let _ = app.emit("dashboard-changed", ());
    }
    // WebView2 creation can be slow during a cold start. The scanner must
    // make progress even if the window manager or renderer is unavailable.
    let ui = app.clone();
    let close_hud = config.close_hud;
    let should_close_popup = close_hud && remaining_active == 0 && !has_pinned_unfinished;
    let show_popup = config.show_popup;
    let transition = tokio::task::spawn_blocking(move || {
        if close_hud {
            if should_close_popup {
                if let Some(w) = ui.get_webview_window(DOWNLOAD_POPUP_LABEL) {
                    if let Err(error) = w.close() {
                        notify(&ui, &error.to_string());
                    }
                }
            }
            if let Some(w) = ui.get_webview_window(&format!("hud-{id}")) {
                if let Err(error) = w.close() {
                    notify(&ui, &error.to_string());
                }
            }
        }
        if !show_popup {
            return false;
        }
        if let Err(error) = crate::completion::show(&ui, id) {
            notify(&ui, &error.to_string());
            return false;
        }
        true
    });
    if !recovered && (chime || config.chime) {
        play_chime(app, &path);
    }
    let status: String = sqlx::query_scalar("SELECT av_status FROM downloads WHERE id=?")
        .bind(id)
        .fetch_one(&e.db)
        .await?;
    let required = config.auto_scan || status == "scanning";
    let result = if required {
        crate::antivirus::scan(&e.db, id, &file).await?
    } else {
        status
    };
    if result == "threat" {
        if !show_popup {
            notify(
                app,
                "Threat detected. Review the flagged file in your download library.",
            );
        }
        return Ok(());
    }
    let safe = !required || result == "clean";
    // An interrupted scan can finish after relaunch. Never replay an old
    // launch, extraction or system power action in the new desktop session.
    if recovered {
        return Ok(());
    }
    if extract && safe {
        let archive = path.clone();
        if let Err(reason) = tokio::task::spawn_blocking(move || extract_archive(&archive)).await? {
            notify(app, &reason.to_string());
        }
    }
    if reveal {
        if let Err(reason) =
            crate::completion::file_action(app, "main", &file, "reveal", false).await
        {
            notify(app, &reason.to_string());
        }
    }
    if open && safe {
        if let Err(reason) = crate::completion::file_action(app, "main", &file, "open", false).await
        {
            notify(app, &reason.to_string());
        }
    }
    if action != "none" && safe {
        if !transition.await? {
            open_hud(app.clone(), id)
                .await
                .map_err(anyhow::Error::msg)?;
        }
        *app.state::<Pending>().0.lock().unwrap() = Some(Countdown {
            id,
            action,
            deadline: 0,
        });
    }
    Ok(())
}

async fn process_completions(app: &tauri::AppHandle, e: &Engine) -> Result<()> {
    let ids: Vec<(i64, bool)> =
        sqlx::query_as("SELECT download_id,recovered FROM completion_queue ORDER BY download_id")
            .fetch_all(&e.db)
            .await?;
    for &(id, recovered) in &ids {
        sqlx::query("DELETE FROM completion_queue WHERE download_id=?")
            .bind(id)
            .execute(&e.db)
            .await?;
        let app = app.clone();
        let e = e.clone();
        tauri::async_runtime::spawn(async move {
            use tauri::Emitter;
            if let Err(reason) = on_completion(&app, &e, id, recovered).await {
                notify(&app, &reason.to_string());
            }
            if !app.webview_windows().is_empty() {
                let _ = app.emit("dashboard-changed", ());
            }
        });
    }
    if !ids.is_empty() && !app.webview_windows().is_empty() {
        use tauri::Emitter;
        let _ = app.emit("dashboard-changed", ());
    }
    let due = {
        let state = app.state::<Pending>();
        let mut pending = state.0.lock().unwrap();
        if pending
            .as_ref()
            .is_some_and(|v| v.deadline > 0 && v.deadline <= millis())
        {
            pending.take()
        } else {
            None
        }
    };
    if let Some(action) = due {
        let visible = [
            DOWNLOAD_POPUP_LABEL.to_string(),
            format!("hud-{}", action.id),
            format!("complete-{}", action.id),
        ]
        .iter()
        .any(|label| {
            app.get_webview_window(label)
                .is_some_and(|w| w.is_visible().unwrap_or(false))
        });
        if visible {
            let _guard = e.control.lock().await;
            e.drain().await;
            power(app, &action.action)?;
        }
    }
    Ok(())
}

pub async fn completion_loop(app: tauri::AppHandle, e: Engine) {
    loop {
        if let Err(reason) = process_completions(&app, &e).await {
            notify(&app, &reason.to_string());
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            continue;
        }
        crate::queue_power::show_countdown_if_ready(&app, &e).await;
        e.completion_ready.notified().await;
    }
}
fn notify(app: &tauri::AppHandle, msg: &str) {
    let _ = app
        .notification()
        .builder()
        .title("SignalField")
        .body(msg)
        .show();
}
