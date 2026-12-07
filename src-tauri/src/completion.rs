use crate::engine::{disk, Engine};
use anyhow::{bail, ensure, Context, Result};
use sqlx::SqlitePool;
use std::{
    collections::HashMap,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

pub fn shell_path(p: &Path) -> Result<String> {
    let s = p
        .to_str()
        .context("The path cannot be represented as text.")?;
    #[cfg(windows)]
    {
        if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
            return Ok(format!(r"\\{unc}"));
        }
        if let Some(local) = s.strip_prefix(r"\\?\") {
            return Ok(local.to_owned());
        }
    }
    Ok(s.to_owned())
}
pub async fn owned_id(db: &SqlitePool, path: &str, label: &str) -> Result<i64> {
    let id: i64 = sqlx::query_scalar(
        "SELECT id FROM downloads WHERE destination_path=? AND status='completed'",
    )
    .bind(path)
    .fetch_optional(db)
    .await?
    .context("This file is no longer a completed download.")?;
    ensure!(
        label == "main"
            || label == crate::dashboard::DOWNLOAD_POPUP_LABEL
            || label == format!("hud-{id}")
            || label == format!("complete-{id}"),
        "This window belongs to another download."
    );
    Ok(id)
}
fn make_window(
    app: &tauri::AppHandle,
    label: &str,
    route: &str,
    title: &str,
    w: f64,
    h: f64,
) -> Result<()> {
    if let Some(window) = app.get_webview_window(label) {
        window.unminimize()?;
        window.show()?;
        window.set_focus()?;
        return Ok(());
    }
    let mut builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App(route.into()))
        .title(title)
        .inner_size(w, h)
        .min_inner_size(340., 220.)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(label == "completion-settings")
        .always_on_top(true)
        .visible(false)
        .center();
    if let Some(profile) = crate::webview_profile(app) {
        builder = builder.data_directory(profile);
    }
    builder.build()?;
    Ok(())
}
pub fn show(app: &tauri::AppHandle, id: i64) -> Result<()> {
    make_window(
        app,
        &format!("complete-{id}"),
        &format!("index.html?complete={id}"),
        "SignalField · Download Complete",
        440.,
        480.,
    )
}
#[tauri::command]
pub async fn open_completion(app: tauri::AppHandle, id: i64) -> Result<(), String> {
    let e = app.state::<Engine>();
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM downloads WHERE id=? AND status='completed')",
    )
    .bind(id)
    .fetch_one(&e.db)
    .await
    .map_err(|e| e.to_string())?;
    if !exists {
        return Err("The file is no longer available.".into());
    }
    let (path,status,stamp,auto):(String,String,Option<String>,bool)=sqlx::query_as("SELECT destination_path,av_status,av_stamp,(SELECT auto_scan FROM completion_settings WHERE id=1) FROM downloads WHERE id=? AND status='completed'")
        .bind(id).fetch_one(&e.db).await.map_err(|e|e.to_string())?;
    if auto
        && (status == "unavailable"
            || status == "clean" && disk::stamp(Path::new(&path)).ok().flatten() != stamp)
    {
        let changed=sqlx::query("UPDATE downloads SET av_status='scanning',av_engine='Antivirus' WHERE id=? AND status='completed' AND av_status=?")
            .bind(id).bind(&status).execute(&e.db).await.map_err(|e|e.to_string())?.rows_affected();
        if changed > 0 {
            let db = e.db.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = crate::antivirus::scan(&db, id, &path).await {
                    eprintln!("Completion scan failed: {error}");
                }
            });
        }
    }
    show(&app, id).map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn open_completion_settings(app: tauri::AppHandle) -> Result<(), String> {
    make_window(
        &app,
        "completion-settings",
        "index.html?completionSettings",
        "SignalField · Completion Settings",
        465.,
        575.,
    )
    .map_err(|e| e.to_string())
}

// Overrides are transient and bound to the specific scanned file and window.
#[derive(Default)]
pub struct Confirmations(Mutex<HashMap<String, (String, Instant)>>);
#[tauri::command]
pub async fn arm_open_anyway(window: tauri::WebviewWindow, path: String) -> Result<(), String> {
    let e = window.state::<Engine>();
    let run: Result<()> = async {
        let id = owned_id(&e.db, &path, window.label()).await?;
        ensure!(
            window.label() == format!("complete-{id}"),
            "Open the warning first."
        );
        let stamp: String =
            sqlx::query_scalar("SELECT av_stamp FROM downloads WHERE id=? AND av_status='threat'")
                .bind(id)
                .fetch_one(&e.db)
                .await?;
        ensure!(
            disk::stamp(Path::new(&path))?.as_deref() == Some(stamp.as_str()),
            "The flagged file has moved or changed."
        );
        let state = window.state::<Confirmations>();
        let mut pending = state.0.lock().unwrap();
        pending.retain(|_, (_, until)| *until > Instant::now());
        pending.insert(
            window.label().into(),
            (stamp, Instant::now() + Duration::from_secs(4)),
        );
        Ok(())
    }
    .await;
    run.map_err(|e| e.to_string())
}
pub fn disarm(app: &tauri::AppHandle, label: &str) {
    app.state::<Confirmations>().0.lock().unwrap().remove(label);
}
pub async fn file_action(
    app: &tauri::AppHandle,
    label: &str,
    path: &str,
    action: &str,
    confirmed: bool,
) -> Result<()> {
    file_action_with_status(app, label, path, action, confirmed)
        .await
        .map(|_| ())
}
async fn file_action_with_status(
    app: &tauri::AppHandle,
    label: &str,
    path: &str,
    action: &str,
    confirmed: bool,
) -> Result<bool> {
    let e = app.state::<Engine>();
    let id = owned_id(&e.db, path, label).await?;
    let mut tx = e.db.begin_with("BEGIN IMMEDIATE").await?;
    let (status,stamp):(String,Option<String>)=sqlx::query_as("SELECT av_status,av_stamp FROM downloads WHERE id=? AND destination_path=? AND status='completed'").bind(id).bind(path).fetch_one(&mut *tx).await?;
    let file = Path::new(path);
    let current = disk::stamp(file)?.context("The downloaded file is missing.")?;
    if action != "reveal" {
        ensure!(status != "scanning", "Wait for the antivirus check.");
        if status == "threat" {
            let permit = app.state::<Confirmations>().0.lock().unwrap().remove(label);
            ensure!(
                confirmed
                    && action == "open"
                    && label == format!("complete-{id}")
                    && permit.is_some_and(|(s, t)| s == current && t > Instant::now()),
                "Review the threat warning before opening this file."
            );
        }
        if matches!(status.as_str(), "clean" | "threat") {
            ensure!(
                stamp.as_deref() == Some(current.as_str()),
                "File changed after scanning. Check the file again."
            );
        }
    }
    let normalized = shell_path(file)?;
    let launched = match action {
        "open" => {
            app.opener().open_path(normalized, None::<&str>)?;
            tx.commit().await?;
            true
        }
        "reveal" => {
            app.opener().reveal_item_in_dir(normalized)?;
            tx.commit().await?;
            true
        }
        "with" => {
            // Release SQLite lock before displaying the interactive OS chooser.
            tx.commit().await?;
            tokio::task::spawn_blocking(move || open_with(&normalized))
                .await
                .map_err(|e| anyhow::anyhow!("Open With task failed: {e}"))??
        }
        _ => bail!("Unknown file action"),
    };
    Ok(launched)
}
fn open_with(path: &str) -> Result<bool> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[repr(C)]
        struct OpenAsInfo {
            pcsz_file: *const u16,
            pcsz_class: *const u16,
            oaif_in_flags: u32,
        }
        #[link(name = "shell32")]
        extern "system" {
            fn SHOpenWithDialog(hwnd_parent: *mut c_void, poainfo: *const OpenAsInfo) -> i32;
        }
        #[link(name = "ole32")]
        extern "system" {
            fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
            fn CoUninitialize();
        }
        #[link(name = "user32")]
        extern "system" {
            fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
        }
        const COINIT_APARTMENTTHREADED: u32 = 0x2;
        const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;
        const OAIF_ALLOW_REGISTRATION: u32 = 0x1;
        const OAIF_EXEC: u32 = 0x4;
        const HR_CANCELLED: i32 = 0x8007_04C7_u32 as i32;

        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        let co = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
        let need_uninit = co >= 0;
        if co < 0 && co != RPC_E_CHANGED_MODE {
            bail!("Could not initialize Windows shell dialog (0x{:08X})", co as u32);
        }
        unsafe { AllowSetForegroundWindow(u32::MAX) };
        let info = OpenAsInfo {
            pcsz_file: wide.as_ptr(),
            pcsz_class: std::ptr::null(),
            oaif_in_flags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
        };
        // Wait synchronously on shell32's modal Open With dialog so HR_CANCELLED vs S_OK is exact.
        let hr = unsafe { SHOpenWithDialog(std::ptr::null_mut(), &info) };
        if need_uninit {
            unsafe { CoUninitialize() };
        }
        if hr < 0 && hr != HR_CANCELLED {
            bail!("Could not open Windows Open With picker (0x{:08X})", hr as u32);
        }
        return Ok(hr >= 0);
    }
    #[cfg(target_os = "macos")]
    {
        const JXA_PICKER: &str = "\
            ObjC.import('AppKit');\n\
            const app = $.NSApplication.sharedApplication;\n\
            app.setActivationPolicy($.NSApplicationActivationPolicyAccessory);\n\
            const panel = $.NSOpenPanel.openPanel;\n\
            panel.title = 'Open download with';\n\
            panel.canChooseFiles = true;\n\
            panel.canChooseDirectories = false;\n\
            panel.allowsMultipleSelection = false;\n\
            panel.treatsFilePackagesAsDirectories = false;\n\
            panel.directoryURL = $.NSURL.fileURLWithPath('/Applications');\n\
            panel.allowedFileTypes = $.NSArray.arrayWithObject('app');\n\
            app.activateIgnoringOtherApps(true);\n\
            if (panel.runModal === $.NSModalResponseOK && panel.URL) {\n\
              ObjC.unwrap(panel.URL.path);\n\
            } else {\n\
              '';\n\
            }";
        let out = std::process::Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", JXA_PICKER])
            .output()?;
        let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if chosen.is_empty() {
            return Ok(false);
        }
        let status = std::process::Command::new("/usr/bin/open")
            .args(["-a", &chosen, path])
            .status()?;
        ensure!(status.success(), "Could not launch the selected application.");
        return Ok(true);
    }
    #[cfg(target_os = "linux")]
    {
        let uri = reqwest::Url::from_file_path(path)
            .map_err(|_| anyhow::anyhow!("Expected an absolute file path"))?;
        let status = std::process::Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.portal.Desktop",
                "--object-path",
                "/org/freedesktop/portal/desktop",
                "--method",
                "org.freedesktop.portal.OpenURI.OpenURI",
                "",
                uri.as_str(),
                "{'ask': <true>}",
            ])
            .status()?;
        return Ok(status.success());
    }
    #[allow(unreachable_code)]
    Ok(false)
}
#[tauri::command]
pub async fn open_downloaded_file(
    window: tauri::WebviewWindow,
    path: String,
    confirmed: Option<bool>,
) -> Result<(), String> {
    let _ = window.set_always_on_top(false);
    file_action(
        window.app_handle(),
        window.label(),
        &path,
        "open",
        confirmed.unwrap_or(false),
    )
    .await
    .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn open_file_with(window: tauri::WebviewWindow, path: String) -> Result<bool, String> {
    let _ = window.set_always_on_top(false);
    file_action_with_status(window.app_handle(), window.label(), &path, "with", false)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn reveal_downloaded_file(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<(), String> {
    let _ = window.set_always_on_top(false);
    file_action(window.app_handle(), window.label(), &path, "reveal", false)
        .await
        .map_err(|e| e.to_string())
}
async fn remove_threat(db: &SqlitePool, id: i64, path: &str) -> Result<()> {
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let (stamp,part,part_stamp):(String,String,Option<String>)=sqlx::query_as("SELECT av_stamp,part_path,av_part_stamp FROM downloads WHERE id=? AND destination_path=? AND status='completed' AND av_status='threat'")
        .bind(id).bind(path).fetch_optional(&mut *tx).await?.context("Only the flagged download can be permanently deleted.")?;
    let current = disk::stamp(Path::new(path))?;
    ensure!(
        current.as_ref().is_none_or(|s| s == &stamp),
        "A different file now occupies this path. It was preserved."
    );
    // A leftover publication hard link belongs to this job. A later file with the
    // same .part name belongs to its new owner and must survive this removal.
    if let Some(saved) = part_stamp {
        if disk::stamp(Path::new(&part))?.as_deref() == Some(saved.as_str()) {
            std::fs::remove_file(&part)?;
        }
    }
    if current.is_some() {
        std::fs::remove_file(path)?;
    }
    sqlx::query("UPDATE downloads SET status='deleted_threat' WHERE id=?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
#[tauri::command]
pub async fn permanently_delete_downloaded_file(
    window: tauri::WebviewWindow,
    e: State<'_, Engine>,
    id: i64,
    path: String,
) -> Result<(), String> {
    if window.label() != format!("complete-{id}") {
        return Err("Open the threat warning to delete this file.".into());
    }
    let _control = e.control.lock().await;
    remove_threat(&e.db, id, &path)
        .await
        .map_err(|e| e.to_string())?;
    let app = window.app_handle();
    if !app.webview_windows().is_empty() {
        use tauri::Emitter;
        let _ = app.emit("dashboard-changed", ());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn harmless_scanner_fixture() {
        // The parent passes this private fixture's file path as a test exclusion.
        let args: Vec<_> = std::env::args().collect();
        let Some(i) = args.iter().position(|arg| arg == "--skip") else {
            return;
        };
        let file = Path::new(&args[i + 1]);
        if !args
            .iter()
            .any(|arg| arg == "completion::tests::harmless_scanner_fixture")
        {
            return;
        }
        assert_eq!(fs::read(file).unwrap(), b"harmless fixture");
        if file.file_name().unwrap() == "flagged sample.txt" {
            println!("Threat name: SignalField.TestFixture");
            std::process::exit(1);
        }
        if file.file_name().unwrap() == "unavailable sample.txt" {
            std::process::exit(7);
        }
    }

    #[test]
    fn scan_persistence_and_permanent_removal() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let root=std::env::temp_dir().join(format!("swiftfetch-scan-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
            fs::create_dir(&root).unwrap();
            let db=crate::storage::open(&root.join("test.sqlite3")).await.unwrap();
            let args=serde_json::json!(["--exact","completion::tests::harmless_scanner_fixture","--nocapture","--skip","{file}"]).to_string();
            sqlx::query("UPDATE completion_settings SET auto_scan=1,custom_exe=?,custom_args=?")
                .bind(std::env::current_exe().unwrap().to_str().unwrap()).bind(args).execute(&db).await.unwrap();
            for (id,name,expected) in [(1,"clean sample.txt","clean"),(2,"unavailable sample.txt","unavailable"),(3,"flagged sample.txt","threat")] {
                let file=root.join(name);let path=file.to_str().unwrap();let part=file.with_extension("txt.part");
                fs::write(&file,b"harmless fixture").unwrap();
                if id==3 {fs::hard_link(&file,&part).unwrap();}
                sqlx::query("INSERT INTO downloads(id,display_name,source_url,destination_path,part_path,created_ms,updated_ms) VALUES(?,?,'https://example.test/file',?,?,0,0)").bind(id).bind(name).bind(path).bind(part.to_str().unwrap()).execute(&db).await.unwrap();
                sqlx::query("UPDATE downloads SET status='completed' WHERE id=?").bind(id).execute(&db).await.unwrap();
                assert_eq!(sqlx::query_scalar::<_,String>("SELECT av_status FROM downloads WHERE id=?").bind(id).fetch_one(&db).await.unwrap(),"scanning");
                assert_eq!(crate::antivirus::scan(&db,id,path).await.unwrap(),expected);
                assert_eq!(sqlx::query_scalar::<_,String>("SELECT av_status FROM downloads WHERE id=?").bind(id).fetch_one(&db).await.unwrap(),expected);
                assert!(owned_id(&db,path,"complete-99").await.is_err());
                assert_eq!(owned_id(&db,path,crate::dashboard::DOWNLOAD_POPUP_LABEL).await.unwrap(),id);
                if id!=3 {
                    assert!(remove_threat(&db,id,path).await.is_err());
                    assert!(file.is_file());
                } else {
                    let moved=root.join("pending-removal.txt");
                    fs::rename(&file,&moved).unwrap();
                    fs::write(&file,b"different file").unwrap();
                    assert!(remove_threat(&db,id,path).await.is_err());
                    assert_eq!(fs::read(&file).unwrap(),b"different file");
                    fs::remove_file(&file).unwrap();
                    fs::rename(moved,&file).unwrap();
                    remove_threat(&db,id,path).await.unwrap();
                    assert!(!file.exists() && !part.exists());
                    assert_eq!(sqlx::query_scalar::<_,String>("SELECT status FROM downloads WHERE id=?").bind(id).fetch_one(&db).await.unwrap(),"deleted_threat");
                }
            }
            sqlx::query("DELETE FROM completion_queue").execute(&db).await.unwrap();
            sqlx::query("UPDATE downloads SET av_status='scanning' WHERE id=1").execute(&db).await.unwrap();
            crate::dashboard::recover_completions(&db).await.unwrap();
            assert_eq!(sqlx::query_as::<_,(i64,bool)>("SELECT download_id,recovered FROM completion_queue").fetch_all(&db).await.unwrap(),vec![(1,true)]);
            db.close().await;
            drop(db);
            // Windows can keep a WAL handle briefly after the pool closes.
            for attempt in 0..20 {
                match fs::remove_dir_all(&root) {
                    Ok(()) => break,
                    Err(e) if e.kind()==std::io::ErrorKind::NotFound => break,
                    Err(e) if attempt<19 && matches!(e.raw_os_error(),Some(32|145)) => {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    Err(e) => panic!("Failed to clean up scanner fixture: {e}"),
                }
            }
        });
    }
}
