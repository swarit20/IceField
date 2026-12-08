#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod antivirus;
mod browser;
mod commands;
mod completion;
mod dashboard;
mod engine;
mod intake;
mod net_probe;
mod packages;
mod resolvers;
mod resolver_forms;
mod host_limits;
mod media_accel;
mod queue_power;
mod space;
mod storage;
mod updates;
mod youtube;
use tauri_plugin_notification::NotificationExt;

use serde::Serialize;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Manager, State, WindowEvent,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Overview {
    transfers: i64,
    used_bytes: i64,
    database: &'static str,
}

#[tauri::command]
async fn overview(db: State<'_, sqlx::SqlitePool>) -> Result<Overview, String> {
    let (transfers, used_bytes): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM downloads), (SELECT confirmed_bytes FROM usage_periods WHERE id = (SELECT active_period FROM quota_policy WHERE id=1))"
    ).fetch_one(db.inner()).await.map_err(|e| e.to_string())?;
    Ok(Overview {
        transfers,
        used_bytes,
        database: "SQLite · WAL",
    })
}

fn webview_profile(app: &tauri::AppHandle) -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("SWIFTFETCH_DATA_DIR") { return Some(std::path::PathBuf::from(p).join("webview")); }
    let legacy = app.path().app_local_data_dir().ok()?.with_file_name("app.swiftfetch.ice");
    legacy.is_dir().then_some(legacy)
}

fn create_main(app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let update_preview = std::env::args().any(|arg| arg == "--update-preview");
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    let mut builder =
        tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("index.html".into()))
            .title("SignalField")
            .inner_size(1100.0, 760.0)
            .min_inner_size(650.0, 510.0)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .background_color(tauri::window::Color(0, 0, 0, 0))
            .devtools(cfg!(debug_assertions) || update_preview)
            .visible(false)
            .center();
    if let Some(profile) = crate::webview_profile(app) {
        builder = builder.data_directory(profile);
    }
    let window = builder.build()?;
    if update_preview {
        window.open_devtools();
    }
    Ok(())
}

fn restore(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    } else {
        let _ = create_main(app);
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    {
        let raw_args: Vec<String> = std::env::args().skip(1).collect();
        if let Some(code) = swiftfetch_bridge::host::try_run_stdio_from_args(&raw_args) {
            std::process::exit(code);
        }
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if !args.iter().any(|v| v == "--browser-wake") {
                restore(app)
            }
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::Updates::default())
        .manage(completion::Confirmations::default())
        .manage(browser::Connections::default())
        .manage(intake::Drafts::default())
        .manage(net_probe::SpeedTestState::default())
        .manage(youtube::YoutubeState::default())
        .setup(|app| {
            let custom_profile = std::env::var_os("SWIFTFETCH_DATA_DIR");
            let profile = match custom_profile.as_ref() {
                Some(path) if std::path::Path::new(&path).is_absolute() => {
                    std::path::PathBuf::from(path)
                }
                Some(_) => return Err("SWIFTFETCH_DATA_DIR must be an absolute directory".into()),
                None => {
                    let current = app.path().app_data_dir()?;
                    let legacy = current.with_file_name("app.swiftfetch.ice");
                    if legacy.join("swiftfetch.sqlite3").is_file() { legacy } else { current }
                },
            };
            #[cfg(windows)]
            if custom_profile.is_none() {
                #[link(name = "kernel32")]
                extern "system" {
                    fn CreateMutexW(attrs: *const (), owner: i32, name: *const u16) -> *mut ();
                    fn GetLastError() -> u32;
                }
                let name: Vec<u16> = "app.swiftfetch.ice-sim\0".encode_utf16().collect();
                // Windows releases this compatibility lock when SignalField exits.
                let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
                if handle.is_null() || unsafe { GetLastError() } == 183 {
                    return Err("Quit the older SwiftFetch from the system tray before opening SignalField.".into());
                }
            }
            #[cfg(windows)]
            if custom_profile.is_none() {
                std::thread::spawn(|| {
                    if let Ok(exe) = std::env::current_exe() {
                        let host = exe.with_file_name("swiftfetch-native-host.exe");
                        if host.is_file()
                            && swiftfetch_bridge::register::verify_windows_registration(&host, false)
                                .is_err()
                        {
                            let _ = swiftfetch_bridge::register::install(&host);
                        }
                    }
                });
            }
            #[cfg(target_os = "macos")]
            if custom_profile.is_none() {
                if let Err(err) = browser::register_macos_native_messaging() {
                    eprintln!("[SignalField] macOS native messaging registration failed: {err:#}");
                }
            }
            let path = profile.join("swiftfetch.sqlite3");
            let pool = tauri::async_runtime::block_on(storage::open(&path))?;
            let handle = app.handle().clone();
            let mut engine =
                tauri::async_runtime::block_on(engine::Engine::open(pool.clone(), move |body| {
                    let _ = handle
                        .notification()
                        .builder()
                        .title("SignalField")
                        .body(body)
                        .show();
                }))?;
            app.manage(packages::PackageRates::default());
            let emitter = app.handle().clone();
            let telemetry_gate = std::sync::Mutex::new((
                Option::<std::time::Instant>::None,
                std::collections::BTreeMap::new(),
            ));
            let throttle = std::time::Duration::from_millis(85);
            engine.telemetry_sink = std::sync::Arc::new(move |snapshot| {
                use tauri::Emitter;
                emitter.state::<packages::PackageRates>().observe(
                    snapshot.id,
                    snapshot.elapsed_ms,
                    snapshot.received,
                );
                if emitter.webview_windows().is_empty() {
                    return;
                }
                let now = std::time::Instant::now();
                let batch = {
                    let mut state = telemetry_gate.lock().unwrap();
                    let (last_at, pending) = &mut *state;
                    pending.insert(snapshot.id, snapshot.clone());
                    if last_at.is_some_and(|prev| now.duration_since(prev) < throttle) {
                        return;
                    }
                    *last_at = Some(now);
                    std::mem::take(pending).into_values().collect::<Vec<_>>()
                };
                let _ = emitter.emit("engine-telemetry", batch);
            });
            let watcher = engine.clone();
            tauri::async_runtime::spawn(async move {
                let mut last_period = watcher.usage().await.ok().map(|v| v.period_id);
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                    let _guard = watcher.control.lock().await;
                    if let Ok(u) = watcher.usage().await {
                        if last_period.is_some_and(|id| id != u.period_id) {
                            if let Ok(ids) = sqlx::query_scalar::<_, i64>(
                                "SELECT id FROM downloads WHERE status='quota_paused'",
                            )
                            .fetch_all(&watcher.db)
                            .await
                            {
                                let _ = watcher.resume_ids(ids).await;
                            }
                        }
                        last_period = Some(u.period_id);
                    }
                }
            });
            tauri::async_runtime::block_on(dashboard::recover_completions(&pool))?;
            app.manage(dashboard::Pending::default());
            app.manage(dashboard::PopupPinned::default());
            app.manage(engine.clone());
            app.manage(pool);
            tauri::async_runtime::spawn(packages::schedule(
                app.handle().clone(),
                engine.clone(),
            ));
            tauri::async_runtime::spawn(dashboard::completion_loop(
                app.handle().clone(),
                engine.clone(),
            ));

            let show =
                MenuItem::with_id(app, "restore", "Open SignalField", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit SignalField", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            TrayIconBuilder::with_id("swiftfetch-tray")
                .icon(app.default_window_icon().expect("bundled icon").clone())
                .tooltip("SignalField")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "restore" => restore(app),
                    "quit" => {
                        let handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let e = handle.state::<engine::Engine>();
                            let _guard = e.control.lock().await;
                            e.drain().await;
                            handle.exit(0);
                        });
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if matches!(
                        event,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                    ) {
                        restore(tray.app_handle());
                    }
                })
                .build(app)?;
            if !std::env::args().any(|a| a == "--browser-wake") {
                create_main(app.handle())?;
            }
            browser::listen(app.handle().clone());
            updates::start(app.handle().clone());
            Ok(())
        })
        .on_window_event(|w, event| {
            #[cfg(target_os = "windows")]
            if let WindowEvent::Focused(focused) = event {
                let target_focused = *focused;
                if let Some(webview) = w.app_handle().get_webview_window(w.label()) {
                    let _ = webview.with_webview(move |platform_webview| unsafe {
                        use webview2_com::Microsoft::Web::WebView2::Win32::{
                            ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
                            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
                        };
                        use windows_core::Interface;
                        if let Ok(core) = platform_webview.controller().CoreWebView2() {
                            if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                                let level = if target_focused {
                                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                                } else {
                                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                                };
                                let _ = core19.SetMemoryUsageTargetLevel(level);
                            }
                        }
                    });
                }
            }
            if matches!(event, WindowEvent::Destroyed) && w.label().starts_with("complete-") {
                completion::disarm(w.app_handle(), w.label());
            }
            if matches!(event, WindowEvent::Destroyed) && w.label().starts_with("intake-") {
                w.state::<intake::Drafts>().discard(w.label());
            }
        })
        .invoke_handler(tauri::generate_handler![
            host_limits::host_rules, host_limits::set_host_rule,
            engine::refresh::refresh_download_url,
            commands::open_challenge_page,
            queue_power::set_queue_power, queue_power::queue_power_status,
            updates::check_github_update,
            updates::installed_version,
            updates::open_release_url,
            updates::update_status,
            updates::apply_update,
            browser::browser_connected,
            browser::open_browser_extension,
            browser::open_browser_extensions_page,
            overview,
            antivirus::av_settings,
            antivirus::detect_av_scanners,
            antivirus::browse_av_scanner,
            antivirus::save_av_settings,
            antivirus::scan_downloaded_file,
            completion::open_completion,
            completion::open_completion_settings,
            completion::arm_open_anyway,
            completion::open_downloaded_file,
            completion::open_file_with,
            completion::reveal_downloaded_file,
            completion::permanently_delete_downloaded_file,
            intake::open_intake,
            intake::intake_seed,
            intake::browser_presented,
            intake::finish_browser_intake,
            intake::fit_intake_window,
            intake::present_intake_window,
            intake::inspect_link,
            intake::accept_intake,
            intake::pick_save_folder,
            space::disk_space_warning,
            space::set_default_save_folder,
            commands::transfers,
            commands::start_download,
            packages::preview_batch_urls,
            packages::add_batch_urls,
            packages::resolve_batch_via_browser,
            packages::pause_package,
            packages::resume_package,
            packages::cancel_package,
            packages::retry_failed_parts,
            packages::replace_package_part_url,
            packages::open_package_folder,
            packages::open_part_page,
            packages::open_failed_parts_in_browser,
            packages::open_package_hud,
            commands::transfer_action,
            commands::quota_usage,
            commands::quota_settings,
            dashboard::dashboard,
            dashboard::clear_queue,
            dashboard::open_hud,
            dashboard::popup_pinned_ids,
            dashboard::dismiss_popup_item,
            dashboard::clear_popup_pinned,
            dashboard::resize_download_popup,
            dashboard::save_options,
            dashboard::tune,
            dashboard::cancel_transfer,
            dashboard::remove_transfer,
            dashboard::finished_file,
            dashboard::acknowledge_power,
            dashboard::set_speed,
            dashboard::cancel_power,
            net_probe::measure_ping,
            net_probe::run_speed_test,
            net_probe::cancel_speed_test,
            youtube::probe_youtube_media,
            youtube::probe_media_url,
            youtube::enqueue_youtube_download
        ])
        .build(tauri::generate_context!())
        .expect("SignalField could not start")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                tauri::async_runtime::block_on(app.state::<youtube::YoutubeState>().shutdown());
            }
            if let tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                // The tray owns the lifetime even when a cold-start popup is the last window.
                api.prevent_exit();
            }
        });
}
