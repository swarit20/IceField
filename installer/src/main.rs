#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod win;
mod zip_extract;

use serde::Deserialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{IconExtWindows, WindowExtWindows};
use tao::window::{Icon, WindowBuilder};
use wry::{WebContext, WebViewBuilder};

static PAYLOAD_ZIP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));
static UI_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/index.html"));
static APP_VERSION: &str = env!("SF_APP_VERSION");
static CHROME_WEB_STORE_URL: &str = env!("SF_STORE_URL");

const WIN_WIDTH: i32 = 568;
const WIN_HEIGHT: i32 = 412;

#[derive(Debug)]
enum UserEvent {
    DragWindow,
    MinimizeWindow,
    CloseWindow,
    Progress { pct: u8, status: &'static str },
    InstallDone { install_dir: String },
    InstallFailed { error: String },
    FolderPicked { path: String },
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
enum IpcCommand {
    Ready,
    Drag,
    Minimize,
    Close,
    BrowsePath { current: String },
    StartInstall { path: String, desktop_shortcut: bool },
    GetExtension { path: String },
    OpenExtensionFolder { path: String },
    LaunchApp { path: String },
}

fn json_escape(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn run_offline_fallback(silent: bool) {
    let target = win::default_install_dir();
    if let Err(err) = win::run_install(&target, true, APP_VERSION, PAYLOAD_ZIP, |_, _| {}) {
        if !silent {
            win::show_error("SignalField Setup", &err);
        }
        std::process::exit(1);
    }
    if !silent {
        let prompt = format!(
            "SignalField v{APP_VERSION} installed to:\n{}\n\n\
             Multi-stream downloads, archive bundling, expired link refresh, and browser bridges are ready.\n\n\
             Launch SignalField now?",
            target.display()
        );
        if win::ask_yes_no("SignalField Setup", &prompt) {
            let _ = win::launch_installed_app(&target);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let uninstall = args.iter().any(|a| a.eq_ignore_ascii_case("--uninstall"));
    let silent = args.iter().any(|a| a.eq_ignore_ascii_case("--silent"));

    if uninstall {
        if !silent
            && !win::ask_yes_no(
                "SignalField Uninstall",
                "Remove SignalField and its browser bridge from this computer?",
            )
        {
            return;
        }
        if let Err(err) = win::run_uninstall(silent) {
            if !silent {
                win::show_error("SignalField Uninstall", &err);
            }
            std::process::exit(1);
        }
        return;
    }

    if silent {
        let target = win::default_install_dir();
        if let Err(err) = win::run_install(&target, true, APP_VERSION, PAYLOAD_ZIP, |_, _| {}) {
            win::show_error("SignalField Setup", &err);
            std::process::exit(1);
        }
        return;
    }

    // Ensure Edge WebView2 Runtime exists cleanly on any Windows 10/11 PC before launching UI.
    if !win::ensure_webview2_runtime() {
        let install_anyway = win::ask_yes_no(
            "SignalField Setup",
            "Microsoft Edge WebView2 Runtime is required to display SignalField, and automatic setup could not reach Microsoft (offline or blocked).\n\n\
             Install SignalField files now anyway (you can install WebView2 Runtime later)?",
        );
        if install_anyway {
            run_offline_fallback(false);
        }
        return;
    }

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window_icon = Icon::from_resource(32512, None).ok();
    let mut builder = WindowBuilder::new()
        .with_title("SignalField Setup")
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size(LogicalSize::new(WIN_WIDTH, WIN_HEIGHT));
    if let Some(icon) = window_icon {
        builder = builder.with_window_icon(Some(icon));
    }

    let window = builder
        .build(&event_loop)
        .expect("Failed creating installer window");
    win::enable_rounded_corners(window.hwnd(), WIN_WIDTH, WIN_HEIGHT, window.scale_factor());

    let installing = Arc::new(AtomicBool::new(false));
    let installed_dir = Arc::new(Mutex::new(win::default_install_dir()));
    let hwnd_raw = window.hwnd();

    let installing_ipc = installing.clone();
    let installed_ipc = installed_dir.clone();
    let proxy_ipc = proxy.clone();

    let web_data = std::env::temp_dir().join("SignalField-Setup-WebView2");
    let _ = std::fs::create_dir_all(&web_data);
    let mut web_context = WebContext::new(Some(web_data));

    let webview = match WebViewBuilder::new_with_web_context(&mut web_context)
        .with_html(UI_HTML)
        .with_ipc_handler(move |req| {
            let body = req.body();
            let Ok(cmd) = serde_json::from_str::<IpcCommand>(body) else {
                return;
            };
            match cmd {
                IpcCommand::Ready => {
                    let default_path = win::default_install_dir().to_string_lossy().into_owned();
                    let _ = proxy_ipc.send_event(UserEvent::FolderPicked { path: default_path });
                }
                IpcCommand::Drag => {
                    let _ = proxy_ipc.send_event(UserEvent::DragWindow);
                }
                IpcCommand::Minimize => {
                    let _ = proxy_ipc.send_event(UserEvent::MinimizeWindow);
                }
                IpcCommand::Close => {
                    if !installing_ipc.load(Ordering::SeqCst) {
                        let _ = proxy_ipc.send_event(UserEvent::CloseWindow);
                    }
                }
                IpcCommand::BrowsePath { current } => {
                    if !installing_ipc.load(Ordering::SeqCst) {
                        if let Some(chosen) = win::pick_install_folder(hwnd_raw, &current) {
                            let _ = proxy_ipc.send_event(UserEvent::FolderPicked { path: chosen });
                        }
                    }
                }
                IpcCommand::StartInstall {
                    path,
                    desktop_shortcut,
                } => {
                    if installing_ipc.swap(true, Ordering::SeqCst) {
                        return;
                    }
                    let target = if path.trim().is_empty() {
                        win::default_install_dir()
                    } else {
                        PathBuf::from(path.trim())
                    };
                    *installed_ipc.lock().unwrap() = target.clone();
                    let worker_proxy = proxy_ipc.clone();
                    let installing_flag = installing_ipc.clone();

                    std::thread::spawn(move || {
                        let res = win::run_install(
                            &target,
                            desktop_shortcut,
                            APP_VERSION,
                            PAYLOAD_ZIP,
                            |pct, status| {
                                let _ = worker_proxy.send_event(UserEvent::Progress { pct, status });
                            },
                        );
                        installing_flag.store(false, Ordering::SeqCst);
                        match res {
                            Ok(()) => {
                                let _ = worker_proxy.send_event(UserEvent::InstallDone {
                                    install_dir: target.to_string_lossy().into_owned(),
                                });
                            }
                            Err(error) => {
                                let _ = worker_proxy.send_event(UserEvent::InstallFailed { error });
                            }
                        }
                    });
                }
                IpcCommand::GetExtension { path } => {
                    let target = if path.trim().is_empty() {
                        installed_ipc.lock().unwrap().clone()
                    } else {
                        PathBuf::from(path.trim())
                    };
                    if win::open_shell_target(CHROME_WEB_STORE_URL).is_err() {
                        let _ = win::open_shell_target(
                            target.join("browser-extension").to_string_lossy().as_ref(),
                        );
                    }
                }
                IpcCommand::OpenExtensionFolder { path } => {
                    let target = if path.trim().is_empty() {
                        installed_ipc.lock().unwrap().clone()
                    } else {
                        PathBuf::from(path.trim())
                    };
                    let _ = win::open_shell_target(
                        target.join("browser-extension").to_string_lossy().as_ref(),
                    );
                }
                IpcCommand::LaunchApp { path } => {
                    let target = if path.trim().is_empty() {
                        installed_ipc.lock().unwrap().clone()
                    } else {
                        PathBuf::from(path.trim())
                    };
                    if let Err(err) = win::launch_installed_app(&target) {
                        win::show_error("SignalField Setup", &err);
                    } else {
                        let _ = proxy_ipc.send_event(UserEvent::CloseWindow);
                    }
                }
            }
        })
        .build(&window)
    {
        Ok(wv) => wv,
        Err(_) => {
            drop(window);
            run_offline_fallback(false);
            return;
        }
    };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if !installing.load(Ordering::SeqCst) {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(user_event) => match user_event {
                UserEvent::DragWindow => {
                    let _ = window.drag_window();
                }
                UserEvent::MinimizeWindow => {
                    window.set_minimized(true);
                }
                UserEvent::CloseWindow => {
                    *control_flow = ControlFlow::Exit;
                }
                UserEvent::FolderPicked { path } => {
                    let js = format!("window.__sfInstaller?.setPath({});", json_escape(&path));
                    let _ = webview.evaluate_script(&js);
                }
                UserEvent::Progress { pct, status } => {
                    let js = format!(
                        "window.__sfInstaller?.setProgress({pct}, {});",
                        json_escape(status)
                    );
                    let _ = webview.evaluate_script(&js);
                }
                UserEvent::InstallDone { install_dir } => {
                    let js = format!(
                        "window.__sfInstaller?.setComplete({});",
                        json_escape(&install_dir)
                    );
                    let _ = webview.evaluate_script(&js);
                }
                UserEvent::InstallFailed { error } => {
                    let js = format!("window.__sfInstaller?.setError({});", json_escape(&error));
                    let _ = webview.evaluate_script(&js);
                }
            },
            _ => {}
        }
    });
}
