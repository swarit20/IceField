use std::sync::Arc;
use swiftfetch_bridge::{ipc, Browser, Reply, Status};
use tauri::{Emitter, Manager};
use tauri_plugin_opener::OpenerExt;

#[derive(Default)]
pub struct Connections(std::sync::Mutex<std::collections::BTreeMap<Browser, usize>>);

impl Connections {
    fn update(&self, app: &tauri::AppHandle, browser: Browser, connected: bool) {
        let mut browsers = self.0.lock().unwrap();
        let count = browsers.entry(browser).or_default();
        let changed = if connected {
            *count += 1;
            *count == 1
        } else {
            *count -= 1;
            *count == 0
        };
        if changed {
            if !connected {
                browsers.remove(&browser);
            }
            let _ = app.emit_to("main", "browser-connection", browsers.keys().copied().collect::<Vec<_>>());
        }
    }
}

#[cfg(target_os = "macos")]
pub fn register_macos_native_messaging() -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    swiftfetch_bridge::register::install_macos_app_host(&exe)
}

#[tauri::command]
pub fn browser_connected(state: tauri::State<'_, Connections>) -> Vec<Browser> {
    state.0.lock().unwrap().keys().copied().collect()
}

#[tauri::command]
pub fn open_browser_extension(app: tauri::AppHandle, store_url: Option<String>, firefox: Option<bool>) -> Result<String, String> {
    if let Some(raw) = store_url {
        let url = reqwest::Url::parse(&raw).map_err(|e| e.to_string())?;
        if url.scheme() != "https" || url.host_str() != Some("chromewebstore.google.com")
            || !url.path().starts_with("/detail/") || !url.username().is_empty()
            || url.password().is_some() || url.port().is_some() {
            return Err("The store listing is unavailable.".into());
        }
        app.opener().open_url(url.as_str(), None::<&str>).map_err(|e| e.to_string())?;
        return Ok(url.to_string());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let firefox = firefox.unwrap_or(false);
    let name = if firefox { "browser-extension-firefox" } else { "browser-extension" };
    let mut folders = vec![exe.with_file_name(name)];
    if let Ok(dir) = app.path().resource_dir() { folders.push(dir.join(name)); }
    if !firefox {
        folders.push(exe.with_file_name("Extension"));
        #[cfg(debug_assertions)]
        folders.push(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../extension"));
    }
    let dir = folders.into_iter().find(|p| p.join("manifest.json").is_file())
        .ok_or("The extension folder is missing.")?;
    let resolved = dir.to_string_lossy().into_owned();
    app.opener().open_path(resolved.clone(), None::<&str>).map_err(|e| e.to_string())?;
    Ok(resolved)
}

#[tauri::command]
pub fn open_browser_extensions_page(browser: String) -> Result<String, String> {
    #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
    let (exe_names, page): (&[&str], &str) = match browser.as_str() {
        "Chrome" => (&["chrome.exe"], "chrome://extensions"),
        "Edge" => (&["msedge.exe"], "edge://extensions"),
        "Brave" => (&["brave.exe"], "brave://extensions"),
        "Opera" => (&["opera.exe", "launcher.exe"], "opera://extensions"),
        "Vivaldi" => (&["vivaldi.exe"], "vivaldi://extensions"),
        "Zen" => (&["zen.exe"], "about:debugging#/runtime/this-firefox"),
        "Firefox" => (&["firefox.exe"], "about:debugging#/runtime/this-firefox"),
        _ => return Err("Unsupported browser selected.".into()),
    };

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::path::PathBuf;

        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let pf = std::env::var_os("ProgramFiles").map(PathBuf::from);
        let pf86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);

        let mut candidates: Vec<PathBuf> = Vec::new();
        let rels: &[&str] = match browser.as_str() {
            "Chrome" => &[r"Google\Chrome\Application\chrome.exe"],
            "Edge" => &[r"Microsoft\Edge\Application\msedge.exe"],
            "Brave" => &[r"BraveSoftware\Brave-Browser\Application\brave.exe"],
            "Opera" => &[r"Programs\Opera\opera.exe", r"Programs\Opera GX\opera.exe", r"Opera\opera.exe", r"Opera GX\opera.exe"],
            "Vivaldi" => &[r"Vivaldi\Application\vivaldi.exe"],
            "Zen" => &[r"Zen Browser\zen.exe", r"Zen\zen.exe", r"Programs\Zen Browser\zen.exe"],
            "Firefox" => &[r"Mozilla Firefox\firefox.exe"],
            _ => &[],
        };
        for root in [local.as_ref(), pf.as_ref(), pf86.as_ref()].into_iter().flatten() {
            for rel in rels {
                candidates.push(root.join(rel));
            }
        }
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                for exe in exe_names {
                    candidates.push(dir.join(exe));
                }
            }
        }
        if let Some(bin) = candidates.into_iter().find(|p| p.is_file()) {
            std::process::Command::new(bin)
                .arg(page)
                .creation_flags(0x08000000)
                .spawn()
                .map_err(|e| e.to_string())?;
            return Ok(page.to_string());
        }
    }

    Err(format!("Open {page} directly in {browser} (URL copied to clipboard)."))
}
use tokio::{
    io::AsyncReadExt,
    sync::{mpsc, Semaphore},
    time::{timeout, Duration},
};

pub fn listen(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut server = match ipc::directory().and_then(|p| ipc::Server::bind(&p)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Browser connection unavailable: {e}");
                return;
            }
        };
        let permits = Arc::new(Semaphore::new(24));
        loop {
            let (mut pipe, proof, token) = match server.accept().await {
                Ok(v) => v,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            };
            let Ok(permit) = permits.clone().try_acquire_owned() else {
                continue;
            };
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _permit = permit;
                let Ok(request) = ipc::receive_request(&mut pipe, &proof, &token).await
                else {
                    return;
                };
                let (offer, owned, interactive) = match request {
                    ipc::Request::Download(offer, owned, interactive) => (offer, owned, interactive),
                    ipc::Request::Presence(browser) => {
                        drop(_permit);
                        let state = app.state::<Connections>();
                        state.update(&app, browser, true);
                        let _ = pipe.read(&mut [0u8; 1]).await;
                        state.update(&app, browser, false);
                        return;
                    }
                };
                if let Ok(session) = crate::intake::browser_session(&offer) {
                    let engine = app.state::<crate::engine::Engine>();
                    match crate::packages::try_auto_rebind_offer(&app, &engine, &offer, session).await {
                        Ok(Some(_download_id)) => {
                            if interactive {
                                let _ = ipc::send(&mut pipe, &Reply::new(Status::Ready)).await;
                                let _ = ipc::send(&mut pipe, &Reply::new(Status::Claimed)).await;
                            } else {
                                let _ = ipc::send(&mut pipe, &Reply::new(Status::Opened)).await;
                            }
                            return;
                        }
                        Ok(None) => {}
                        Err(err) => {
                            eprintln!("[SignalField] Auto-rebind bundle part fell back to intake: {err:#}");
                        }
                    }
                }
                if interactive && offer.silent {
                    if ipc::send(&mut pipe,&Reply::new(Status::Ready)).await.is_err(){return;}
                    let reply=match crate::intake::silent_capture(&app,&offer).await {
                        Ok(())=>Reply::new(Status::Claimed), Err(error)=>Reply::failure(error)
                    };
                    let _=ipc::send(&mut pipe,&reply).await;
                    return;
                }
                let (tx, mut rx) = mpsc::unbounded_channel();
                let label =
                    match crate::intake::open_browser(app.clone(), offer, tx, owned, interactive)
                        .await
                    {
                        Ok(label) => label,
                        Err(reason) => {
                            eprintln!("New download window could not open: {reason}");
                            let _ = ipc::send(&mut pipe, &Reply::failure(reason)).await;
                            return;
                        }
                    };
                if owned && !interactive {
                    // Chrome already cancelled its download. Once created, the window
                    // belongs to the desktop even if Chrome closes its messaging port.
                    let reply = match timeout(Duration::from_secs(17), rx.recv()).await {
                        Ok(Some(Status::Presented | Status::Claimed | Status::Cancelled)) => {
                            Reply::new(Status::Opened)
                        }
                        Ok(_) => Reply::failure("The download window closed before it was ready"),
                        Err(_) => Reply::failure(
                            "SignalField created the window but its interface has not responded",
                        ),
                    };
                    let _ = ipc::send(&mut pipe, &reply).await;
                    return;
                }
                let mut closed = [0u8];
                let mut presented = false;
                loop {
                    let event = {
                        use futures_util::future::{select, Either};
                        let wait = async {
                            let disconnected = std::pin::pin!(pipe.read(&mut closed));
                            let decision = std::pin::pin!(rx.recv());
                            match select(disconnected, decision).await {
                                Either::Left(_) => None,
                                Either::Right((event, _)) => event,
                            }
                        };
                        if presented {
                            Ok(wait.await)
                        } else {
                            timeout(Duration::from_secs(17), wait).await
                        }
                    };
                    if interactive && event.is_err() {
                        let reply = Reply::failure(
                            "SignalField created the window but its interface has not responded.",
                        );
                        let _ = ipc::send(&mut pipe, &reply).await;
                        break;
                    }
                    let event = event.ok().flatten();
                    let status = match event {
                        Some(Status::Presented) if interactive => Status::Ready,
                        Some(status) => status,
                        None if interactive => Status::Cancelled,
                        None => Status::Browser,
                    };
                    let sent = ipc::send(&mut pipe, &Reply::new(status)).await.is_ok();
                    if !sent || event.is_none() {
                        if interactive {
                            break;
                        }
                        app.state::<crate::intake::Drafts>().discard(&label);
                        if let Some(w) = app.get_webview_window(&label) {
                            let _ = w.close();
                        }
                        break;
                    }
                    if interactive && status == Status::Browser {
                        let ack =
                            timeout(Duration::from_secs(17), ipc::read::<Reply>(&mut pipe)).await;
                        let (result, disconnected) = match ack {
                            Ok(Ok(reply)) if reply.ok && reply.status == Status::Claimed => (Ok(()),false),
                            Ok(Ok(reply)) => (Err(reply.error.unwrap_or_else(||"The browser could not start the download.".into())),false),
                            _ => (Err("Browser confirmation unavailable. Check your browser downloads.".into()),true),
                        };
                        let accepted = result.is_ok();
                        app.state::<crate::intake::Drafts>()
                            .finish_session(&label, result);
                        if accepted {
                            let _ = ipc::send(&mut pipe, &Reply::new(Status::Claimed)).await;
                        }
                        if accepted || disconnected {
                            break;
                        }
                        continue;
                    }
                    if status.terminal() {
                        break;
                    }
                    presented = true;
                }
            });
        }
    });
}
