use crate::engine::{
    http::{parse_url, Probe, Session},
    intake::{self, Collision, Outcome, Request},
    Engine,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};
use swiftfetch_bridge::{Offer, Status};
use tauri::{
    LogicalSize, Manager, Monitor, PhysicalPosition, Position, Size, State, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Default)]
pub struct Drafts {
    next: AtomicU64,
    windows: Mutex<HashMap<String, Draft>>,
}
struct Draft {
    initial: String,
    owned: bool,
    interactive: bool,
    confirmation: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    offer: Option<Offer>,
    browser: Option<UnboundedSender<Status>>,
    session: Session,
    checked: Option<CheckedLink>,
    inspection: u64,
    accepted: Option<(i64, bool)>,
    fitted_size: Option<(u32, u32)>,
}

struct CheckedLink {
    entered_url: String,
    download_url: String,
    probe: Probe,
    session: Session,
}
impl Drafts {
    pub fn finish_session(&self, label: &str, result: Result<(), String>) {
        if let Some(confirm) = self
            .windows
            .lock()
            .unwrap()
            .get_mut(label)
            .and_then(|d| d.confirmation.take())
        {
            let _ = confirm.send(result);
        }
    }
    pub fn discard(&self, label: &str) {
        self.windows.lock().unwrap().remove(label);
    }
}
pub async fn open(app: tauri::AppHandle, url: String, session: Session) -> Result<(), String> {
    create(app, url, session, None, None, false, false)
        .await
        .map(|_| ())
}
pub async fn open_browser(
    app: tauri::AppHandle,
    offer: Offer,
    tx: UnboundedSender<Status>,
    owned: bool,
    interactive: bool,
) -> Result<String, String> {
    let session = browser_session(&offer)?;
    create(
        app,
        offer.url.clone(),
        session,
        Some(offer),
        Some(tx),
        owned,
        interactive,
    )
    .await
}
pub(crate) fn browser_session(offer: &Offer) -> Result<Session,String> {
    Ok(Session {
        cookie: if offer.cookie.is_empty() {
            None
        } else {
            Some(offer.cookie.parse().map_err(|_| "Invalid cookie")?)
        },
        referer: if offer.referrer.is_empty() {
            None
        } else {
            Some(offer.referrer.parse().map_err(|_| "Invalid referrer")?)
        },
        agent: if offer.agent.is_empty() {
            None
        } else {
            Some(offer.agent.parse().map_err(|_| "Invalid user agent")?)
        },
    })
}

pub async fn silent_capture(app:&tauri::AppHandle, offer:&Offer)->Result<(),String> {
    let engine=app.state::<Engine>();
    let session=browser_session(offer)?;
    let (url,probe,session)=if crate::resolvers::is_landing_link(&offer.url) {
        let (url,p,s)=crate::resolvers::resolve(&engine,&offer.url).await.map_err(|e|e.to_string())?;
        (url.to_string(),p,s)
    } else {
        let p=engine.probe_browser(&offer.url,&session).await.map_err(|e|e.to_string())?;
        (offer.url.clone(),p,session)
    };
    check_browser_file(offer,&probe)?;
    let name=if crate::engine::valid_name(&offer.filename) {offer.filename.clone()} else {probe.name.clone()};
    let request=Request {url,name,folder:crate::space::configured_save_dir(app,&engine.db).await,category:"Auto".into(),connections:8,queued:false,size:probe.length,budget:None,sha256:None};
    let result=intake::submit(&engine,&request,&probe,session.clone(),"check",None).await.map_err(|e|e.to_string())?;
    if let Outcome::Duplicate{collision}=result {
        let result=intake::submit(&engine,&request,&probe,session,"number",Some(&collision)).await.map_err(|e|e.to_string())?;
        if !matches!(result,Outcome::Accepted{..}) { return Err("The destination changed during capture.".into()); }
    }
    if !app.webview_windows().is_empty() {
        use tauri::Emitter;
        let _ = app.emit("dashboard-changed", ());
    }
    Ok(())
}

fn point_in_monitor(x: f64, y: f64, monitor: &Monitor) -> bool {
    let pos = monitor.position();
    let size = monitor.size();
    let left = pos.x as f64;
    let top = pos.y as f64;
    x >= left && x < left + size.width as f64 && y >= top && y < top + size.height as f64
}

fn active_monitor(
    app: &tauri::AppHandle,
    window: Option<&WebviewWindow>,
    prefer_cursor: bool,
) -> Option<Monitor> {
    if prefer_cursor {
        if let (Ok(cursor), Ok(monitors)) = (app.cursor_position(), app.available_monitors()) {
            if let Some(monitor) = monitors
                .into_iter()
                .find(|m| point_in_monitor(cursor.x, cursor.y, m))
            {
                return Some(monitor);
            }
        }
    }
    if let Some(monitor) = window.and_then(|w| w.current_monitor().ok().flatten()) {
        return Some(monitor);
    }
    if let Some(monitor) = app
        .get_webview_window("main")
        .and_then(|w| w.current_monitor().ok().flatten())
    {
        return Some(monitor);
    }
    app.primary_monitor().ok().flatten()
}

pub fn centered_physical_position(
    work_pos: (i32, i32),
    work_size: (u32, u32),
    win_size: (u32, u32),
) -> (i32, i32) {
    let (wx, wy) = work_pos;
    let (ww, wh) = work_size;
    let (pw, ph) = win_size;
    let max_x = wx + (ww as i32 - pw as i32).max(0);
    let max_y = wy + (wh as i32 - ph as i32).max(0);
    let raw_x = wx + (ww as i32 - pw as i32) / 2;
    let raw_y = wy + (wh as i32 - ph as i32) / 2;
    let x = raw_x.clamp(wx, max_x);
    let mut y = raw_y.clamp(wy, max_y);
    if ph <= wh {
        y = y.min(wy + wh as i32 - ph as i32);
    }
    (x, y)
}

fn center_window_in_work_area(
    app: &tauri::AppHandle,
    window: &WebviewWindow,
    prefer_cursor: bool,
    size_override: Option<(u32, u32)>,
) -> Result<(), String> {
    let Some(monitor) = active_monitor(app, Some(window), prefer_cursor) else {
        return window.center().map_err(|e| e.to_string());
    };
    let win_size = match size_override {
        Some(size) => size,
        None => {
            let outer = window.outer_size().map_err(|e| e.to_string())?;
            (outer.width, outer.height)
        }
    };
    let area = monitor.work_area();
    let (x, y) = centered_physical_position(
        (area.position.x, area.position.y),
        (area.size.width, area.size.height),
        win_size,
    );
    window
        .set_position(Position::Physical(PhysicalPosition::new(x, y)))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn fit_intake_window(
    app: tauri::AppHandle,
    window: WebviewWindow,
    drafts: State<'_, Drafts>,
    width: f64,
    height: f64,
) -> Result<(), String> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err("Invalid intake popup dimensions.".to_string());
    }
    let monitor = active_monitor(&app, Some(&window), false);
    let scale = monitor
        .as_ref()
        .map(|m| m.scale_factor())
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or_else(|| window.scale_factor().unwrap_or(1.0).max(1.0));
    let (target_w, target_h) = if let Some(ref m) = monitor {
        let area = m.work_area();
        let max_w = (area.size.width as f64 / scale).floor().max(390.0);
        let max_h = (area.size.height as f64 / scale).floor().max(168.0);
        (width.clamp(390.0, max_w), height.clamp(168.0, max_h))
    } else {
        (width.max(390.0), height.max(168.0))
    };
    window
        .set_size(Size::Logical(LogicalSize::new(target_w, target_h)))
        .map_err(|e| e.to_string())?;
    let phys_w = (target_w * scale).round().max(1.0) as u32;
    let phys_h = (target_h * scale).round().max(1.0) as u32;
    if let Some(draft) = drafts.windows.lock().unwrap().get_mut(window.label()) {
        draft.fitted_size = Some((phys_w, phys_h));
    }
    center_window_in_work_area(&app, &window, false, Some((phys_w, phys_h)))
}

#[tauri::command]
pub fn present_intake_window(
    app: tauri::AppHandle,
    window: WebviewWindow,
    drafts: State<'_, Drafts>,
) -> Result<(), String> {
    let fitted = drafts
        .windows
        .lock()
        .unwrap()
        .get(window.label())
        .and_then(|draft| draft.fitted_size);
    center_window_in_work_area(&app, &window, false, fitted)?;
    window.set_always_on_top(true).map_err(|e| e.to_string())?;
    window.show().map_err(|e| e.to_string())?;
    let _ = window.unminimize();
    window.set_focus().map_err(|e| e.to_string())?;
    Ok(())
}

async fn create(
    app: tauri::AppHandle,
    url: String,
    session: Session,
    offer: Option<Offer>,
    browser: Option<UnboundedSender<Status>>,
    owned: bool,
    interactive: bool,
) -> Result<String, String> {
    if !url.is_empty() {
        parse_url(&url).map_err(|e| e.to_string())?;
    }
    let drafts = app.state::<Drafts>();
    let label = format!("intake-{}", drafts.next.fetch_add(1, Ordering::Relaxed));
    drafts.windows.lock().unwrap().insert(
        label.clone(),
        Draft {
            initial: url,
            owned,
            interactive,
            confirmation: None,
            offer,
            browser,
            session,
            checked: None,
            inspection: 0,
            accepted: None,
            fitted_size: None,
        },
    );
    let mut builder =
        WebviewWindowBuilder::new(&app, &label, WebviewUrl::App("index.html?intake=1".into()))
            .title("SignalField · New download")
            .inner_size(500., 260.)
            .min_inner_size(390., 168.)
            .always_on_top(true)
            .decorations(false)
            .resizable(false)
            .transparent(true)
            .shadow(false)
            .visible(false);
    if let Some(profile) = crate::webview_profile(&app) {
        builder = builder.data_directory(profile);
    }
    let window = match builder.build() {
        Ok(window) => window,
        Err(e) => {
            drafts.discard(&label);
            return Err(e.to_string());
        }
    };
    let _ = center_window_in_work_area(&app, &window, true, None);
    Ok(label)
}
#[tauri::command]
pub async fn open_intake(app: tauri::AppHandle, url: String) -> Result<(), String> {
    open(app, url, Session::default()).await
}
#[derive(Serialize)]
pub struct Seed {
    browser: bool,
    held: bool,
    browser_session: bool,
    filename: Option<String>,
    url: String,
    folder: PathBuf,
}
#[tauri::command]
pub async fn intake_seed(
    window: WebviewWindow,
    e: State<'_, Engine>,
    drafts: State<'_, Drafts>,
) -> Result<Seed, String> {
    let folder = crate::space::configured_save_dir(window.app_handle(), &e.db).await;
    let map = drafts.windows.lock().unwrap();
    let draft = map
        .get(window.label())
        .ok_or("Download window has expired")?;
    Ok(Seed {
        url: draft.initial.clone(),
        browser: draft.offer.is_some(),
        held: draft.offer.is_some() && !draft.owned,
        browser_session: draft.interactive,
        filename: draft.offer.as_ref().and_then(|o| {
            if !o.filename.is_empty() {
                return Some(o.filename.clone());
            }
            let link = parse_url(&o.url).ok()?;
            let name = link.path_segments()?.next_back()?;
            (!name.is_empty()).then(|| {
                percent_encoding::percent_decode_str(name)
                    .decode_utf8_lossy()
                    .into_owned()
            })
        }),
        folder,
    })
}
#[derive(Serialize)]
pub struct Info {
    package_part: Option<(i64, String)>,
    name: String,
    size: Option<i64>,
    resumable: bool,
    can_split: bool,
}
fn check_browser_file(offer: &Offer, probe: &Probe) -> Result<(), String> {
    let web_page = |mime: &str| matches!(mime, "text/html" | "application/xhtml+xml");
    let filename = offer.filename.to_ascii_lowercase();
    let expects_page = web_page(&offer.mime.to_ascii_lowercase())
        || (offer.mime.is_empty()
            && [".html", ".htm", ".xhtml"]
                .iter()
                .any(|ext| filename.ends_with(ext)));
    if probe.mime.as_deref().is_some_and(web_page) && !expects_page {
        return Err(
            "The site sent SignalField a web page. The file may require your browser sign-in."
                .into(),
        );
    }
    if let Some((expected, actual)) = offer.size.zip(probe.length).filter(|(a, b)| a != b) {
        return Err(format!(
            "The browser reported {expected} bytes. The site offered SignalField {actual} bytes."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_offers_distinguish_a_login_page_from_an_html_attachment() {
        let mut offer = Offer {
            silent: false,
            url: "https://example.test/course/file".into(),
            filename: "handout.pdf".into(),
            size: Some(500),
            mime: "application/pdf".into(),
            referrer: String::new(),
            agent: String::new(),
            cookie: String::new(),
        };
        let mut probe = Probe {
            length: Some(500),
            mime: Some("text/html".into()),
            name: "file".into(),
            header_filename: false,
            etag: None,
            modified: None,
            ranges: false,
            repr_sha256: None,
            open_ended: false,
        };
        assert!(check_browser_file(&offer, &probe)
            .unwrap_err()
            .contains("sign-in"));
        offer.mime.clear();
        assert!(check_browser_file(&offer, &probe).is_err());
        offer.filename = "handout.html".into();
        assert!(check_browser_file(&offer, &probe).is_ok());
        probe.length = Some(123);
        assert!(check_browser_file(&offer, &probe)
            .unwrap_err()
            .contains("123 bytes"));
    }

    #[test]
    fn centered_physical_position_centers_within_work_area() {
        // Simulates 2x Retina 2940x1960 display with menu bar (y=76) and bottom Dock (128px).
        let (x, y) = centered_physical_position((0, 76), (2940, 1756), (1000, 1040));
        assert_eq!((x, y), (970, 434));
        assert!(y + 1040 <= 76 + 1756);
    }

    #[test]
    fn centered_physical_position_clamps_above_dock_and_menu_bar() {
        let (x, y) = centered_physical_position((100, 80), (2000, 1200), (1000, 1180));
        assert_eq!(x, 600);
        assert_eq!(y, 90);
        assert!(y >= 80);
        assert!(y + 1180 <= 80 + 1200);

        let (x_over, y_over) = centered_physical_position((100, 80), (2000, 1200), (2400, 1500));
        assert_eq!((x_over, y_over), (100, 80));
    }

    #[test]
    fn centered_physical_position_respects_secondary_monitor_offset() {
        let (x, y) = centered_physical_position((3024, 50), (2560, 1390), (1000, 800));
        assert_eq!((x, y), (3804, 345));
    }
}
#[tauri::command]
pub async fn inspect_link(
    window: WebviewWindow,
    e: State<'_, Engine>,
    drafts: State<'_, Drafts>,
    url: String,
) -> Result<Info, String> {
    let (session, browser, inspection) = {
        let mut map = drafts.windows.lock().unwrap();
        let d = map
            .get_mut(window.label())
            .ok_or("Download window has expired")?;
        d.inspection = d.inspection.wrapping_add(1);
        d.checked = None;
        if d.initial == url {
            (d.session.clone(), d.offer.is_some(), d.inspection)
        } else {
            (Session::default(), false, d.inspection)
        }
    };
    let resolve_direct = !browser && parse_url(&url).is_ok_and(|url| url.host_str() == Some("dl.fuckingfast.co"));
    let (download_url, mut probe, session) = if crate::resolvers::is_landing_link(&url) || resolve_direct {
        let (direct, probe, session) = crate::resolvers::resolve(&e, &url).await
            .map_err(|e| format!("{e:#}"))?;
        (direct.to_string(), probe, session)
    } else {
        let probe = if browser {
            e.probe_browser(&url, &session).await
        } else {
            e.probe(&url, &session).await
        }.map_err(|e| format!("{e:#}"))?;
        (url.clone(), probe, session)
    };
    {
        let map = drafts.windows.lock().unwrap();
        if let Some(d) = map.get(window.label()).filter(|d| d.initial == url) {
            if let Some(o) = &d.offer {
                check_browser_file(o, &probe)?;
                if crate::engine::valid_name(&o.filename) {
                    probe.name = o.filename.clone()
                }
            }
        }
    }
    let info = Info {
        package_part: crate::packages::failed_part(&e, &probe.name).await.map_err(|e| e.to_string())?,
        name: probe.name.clone(),
        size: probe.length,
        resumable: probe.ranges
            && probe.length.is_some()
            && (probe.validator().is_some() || probe.repr_sha256.is_some()),
        can_split: probe.ranges && probe.length.is_some(),
    };
    if let Some(d) = drafts.windows.lock().unwrap().get_mut(window.label()).filter(|d| d.inspection == inspection) {
        d.checked = Some(CheckedLink { entered_url: url, download_url, probe, session });
    }
    Ok(info)
}
#[tauri::command]
pub async fn accept_intake(
    window: WebviewWindow,
    e: State<'_, Engine>,
    drafts: State<'_, Drafts>,
    mut request: Request,
    choice: String,
    review: Option<Collision>,
) -> Result<Outcome, String> {
    let (probe, session) = {
        let map = drafts.windows.lock().unwrap();
        let d = map
            .get(window.label())
            .ok_or("Download window has expired")?;
        if let Some((id, started)) = d.accepted {
            return Ok(Outcome::Accepted { id, started });
        }
        let checked = d.checked.as_ref().ok_or("Inspect the link first")?;
        if checked.entered_url != request.url {
            return Err("The URL changed. Inspect the link again.".into());
        }
        request.url.clone_from(&checked.download_url);
        (checked.probe.clone(), checked.session.clone())
    };
    let result = if let Some(part) = choice.strip_prefix("package:") {
        let id = crate::packages::repair_part(&e, part.parse().map_err(|_| "Invalid part")?, &request.url, &probe, session)
            .await.map_err(|e| format!("{e:#}"))?;
        Outcome::Accepted { id, started: false }
    } else { intake::submit(&e, &request, &probe, session, &choice, review.as_ref())
        .await
        .map_err(|e| format!("{e:#}"))? };
    if let Outcome::Accepted { id, started } = result {
        if !choice.starts_with("package:") && request.folder.is_absolute() {
            crate::space::set_configured_save_dir(window.app_handle(), &e.db, &request.folder).await;
        }
        if let Some(d) = drafts.windows.lock().unwrap().get_mut(window.label()) {
            d.accepted = Some((id, started));
            if let Some(tx) = d.browser.take() {
                let _ = tx.send(Status::Claimed);
            }
        }
        if !window.app_handle().webview_windows().is_empty() {
            use tauri::Emitter;
            let _ = window.app_handle().emit("dashboard-changed", ());
        }
        if started {
            if let Err(reason) = crate::dashboard::open_hud(window.app_handle().clone(), id).await {
                let _ = window
                    .notification()
                    .builder()
                    .title("Download started")
                    .body(reason)
                    .show();
            }
        }
    }
    Ok(result)
}
#[tauri::command]
pub async fn pick_save_folder() -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(||->Result<Option<String>,String>{
        use std::process::Command;
        #[cfg(windows)]
        let result={
            use std::os::windows::process::CommandExt;
            let ps=PathBuf::from(std::env::var_os("SystemRoot").ok_or("Windows system folder unavailable")?).join("System32/WindowsPowerShell/v1.0/powershell.exe");
            Command::new(ps).creation_flags(0x08000000).args(["-NoProfile","-STA","-Command",
                "Add-Type -AssemblyName System.Windows.Forms; $w=New-Object Windows.Forms.Form; $w.TopMost=$true; $d=New-Object Windows.Forms.FolderBrowserDialog; try { if($d.ShowDialog($w) -eq 'OK'){[Console]::OutputEncoding=New-Object Text.UTF8Encoding($false);[Console]::Write($d.SelectedPath)} } finally {$d.Dispose();$w.Dispose()}"]).output()
        };
        #[cfg(target_os="macos")]let result=Command::new("/usr/bin/osascript").args(["-e","try","-e","POSIX path of (choose folder)","-e","on error number -128","-e","return \"\"","-e","end try"]).output();
        #[cfg(target_os="linux")]let result=Command::new("zenity").args(["--file-selection","--directory"]).output().or_else(|_|Command::new("kdialog").arg("--getexistingdirectory").output());
        let out=result.map_err(|_|"Folder picker unavailable. Enter the folder path directly.".to_string())?;
        if !out.status.success(){if out.status.code()==Some(1){return Ok(None)}return Err("Folder picker could not open".into())}
        let path=String::from_utf8(out.stdout).map_err(|e|e.to_string())?.trim_end_matches(['\r','\n']).to_owned();
        Ok((!path.is_empty()).then_some(path))
    }).await.map_err(|e|e.to_string())?
}

#[tauri::command]
pub fn browser_presented(window: WebviewWindow, drafts: State<Drafts>) {
    if let Some(tx) = drafts
        .windows
        .lock()
        .unwrap()
        .get(window.label())
        .and_then(|d| d.browser.as_ref())
    {
        let _ = tx.send(Status::Presented);
    }
}
#[tauri::command]
pub async fn finish_browser_intake(
    window: WebviewWindow,
    drafts: State<'_, Drafts>,
    cancel: bool,
) -> Result<(), String> {
    let wait = {
        let mut map = drafts.windows.lock().unwrap();
        let draft = map
            .get_mut(window.label())
            .ok_or("Download window expired")?;
        if cancel || !draft.interactive {
            if let Some(tx) = draft.browser.take() {
                let _ = tx.send(if cancel {
                    Status::Cancelled
                } else {
                    Status::Browser
                });
            }
            return Ok(());
        }
        if draft.confirmation.is_some() {
            return Err("Waiting for the browser".into());
        }
        let (confirm, wait) = tokio::sync::oneshot::channel();
        draft
            .browser
            .as_ref()
            .ok_or("The browser has disconnected")?
            .send(Status::Browser)
            .map_err(|_| "The browser has disconnected. Reopen the original link.")?;
        draft.confirmation = Some(confirm);
        wait
    };
    match tokio::time::timeout(std::time::Duration::from_secs(19), wait).await {
        Ok(Ok(result)) => result,
        _ => {
            drafts.finish_session(window.label(), Err("Browser disconnected".into()));
            Err("Check your browser downloads. SignalField did not receive a confirmation.".into())
        }
    }
}
