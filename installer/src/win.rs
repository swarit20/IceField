use serde::{Deserialize, Serialize};
use serde_json::json;
use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, IShellLinkW, SHCreateItemFromParsingName,
    SHGetKnownFolderPath, ShellExecuteW, ShellLink, FOLDERID_Desktop, FOLDERID_Programs,
    FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_YESNO, IDYES, SW_SHOWNORMAL,
};
use windows_core::{Interface, HSTRING, PCWSTR};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, KEY_WRITE};
use winreg::RegKey;

use crate::zip_extract;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const APP_NAME: &str = "IceField";
const UNINSTALL_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\IceField";
const UNINSTALL_EXE_NAME: &str = "IceField-Uninstall.exe";
const INSTALL_MANIFEST_NAME: &str = ".icefield-install.json";

const NATIVE_HOST_NAME: &str = "app.swiftfetch.ice";
const WEBVIEW2_CLIENT_GUID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

const NATIVE_VENDORS: &[(&str, &str)] = &[
    (r"Google\Chrome", "signalfield.chromium.json"),
    (r"Microsoft\Edge", "signalfield.chromium.json"),
    (r"BraveSoftware\Brave-Browser", "signalfield.chromium.json"),
    ("Chromium", "signalfield.chromium.json"),
    ("Mozilla", "signalfield.mozilla.json"),
];

const WEBVIEW2_BOOTSTRAPPER_URL: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";

#[derive(Serialize, Deserialize)]
struct InstallManifest {
    install_dir: String,
    files: Vec<String>,
    desktop_shortcut: bool,
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

pub fn default_install_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Default\AppData\Local"))
        .join(APP_NAME)
}

pub fn enable_rounded_corners(hwnd_raw: isize, logical_w: i32, logical_h: i32, scale: f64) {
    let hwnd = HWND(hwnd_raw as *mut c_void);
    let pref = DWMWCP_ROUND;
    let dwm_ok = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&pref as *const _) as *const c_void,
            std::mem::size_of_val(&pref) as u32,
        )
    };
    if dwm_ok.is_err() {
        // Clean rounded window region fallback on Windows 10
        let pw = (logical_w as f64 * scale).round() as i32;
        let ph = (logical_h as f64 * scale).round() as i32;
        let radius = (22.0 * scale).round() as i32;
        unsafe {
            let rgn = CreateRoundRectRgn(0, 0, pw + 1, ph + 1, radius, radius);
            if !rgn.is_invalid() {
                let _ = SetWindowRgn(hwnd, Some(rgn), true);
            }
        }
    }
}

pub fn has_webview2_runtime() -> bool {
    let sub_wow = format!(
        r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}"
    );
    let sub_native = format!(r"SOFTWARE\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}");
    let sub_cu = format!(r"Software\Microsoft\EdgeUpdate\Clients\{WEBVIEW2_CLIENT_GUID}");

    let roots = [
        (HKEY_LOCAL_MACHINE, sub_wow.as_str(), KEY_READ),
        (HKEY_LOCAL_MACHINE, sub_native.as_str(), KEY_READ | KEY_WOW64_64KEY),
        (HKEY_CURRENT_USER, sub_cu.as_str(), KEY_READ),
    ];

    for (hive, path, flags) in roots {
        if let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(path, flags) {
            if let Ok(ver) = key.get_value::<String, _>("pv") {
                if !ver.trim().is_empty() && ver.trim() != "0.0.0.0" {
                    return true;
                }
            }
        }
    }
    false
}

fn run_webview2_installer(exe_path: &Path) -> bool {
    let status = Command::new(exe_path)
        .args(["/silent", "/install"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    status.is_ok_and(|s| s.success()) && has_webview2_runtime()
}

/// Ensures Microsoft Edge WebView2 Runtime is available by checking the system,
/// any offline runtime installer placed beside Setup, or Microsoft's official evergreen bootstrapper.
pub fn ensure_webview2_runtime() -> bool {
    if has_webview2_runtime() {
        return true;
    }

    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        for name in [
            "MicrosoftEdgeWebview2RuntimeInstallerX64.exe",
            "MicrosoftEdgeWebView2Setup.exe",
        ] {
            let candidate = dir.join(name);
            if candidate.is_file() && run_webview2_installer(&candidate) {
                return true;
            }
        }
    }

    let bootstrapper = std::env::temp_dir().join("IceField-WebView2Setup.exe");
    let _ = fs::remove_file(&bootstrapper);

    let sys_curl = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join(r"System32\curl.exe");
    let downloaded = Command::new(if sys_curl.is_file() {
        sys_curl.as_os_str()
    } else {
        std::ffi::OsStr::new("curl.exe")
    })
    .args([
        "-fsSL",
        "--connect-timeout",
        "8",
        "--max-time",
        "60",
        "-o",
    ])
    .arg(&bootstrapper)
    .arg(WEBVIEW2_BOOTSTRAPPER_URL)
    .creation_flags(CREATE_NO_WINDOW)
    .status()
    .is_ok_and(|s| s.success());

    let ok = if downloaded
        && fs::metadata(&bootstrapper).map(|m| m.len() >= 500_000).unwrap_or(false)
    {
        run_webview2_installer(&bootstrapper)
    } else {
        false
    };
    let _ = fs::remove_file(&bootstrapper);
    ok
}

pub fn pick_install_folder(hwnd_raw: isize, current: &str) -> Option<String> {
    ensure_com();
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let _ = dialog.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);

        let initial_parent = Path::new(current)
            .ancestors()
            .find(|p| p.is_dir())
            .map(|p| p.to_path_buf());
        if let Some(dir) = initial_parent {
            let wdir = HSTRING::from(dir.to_string_lossy().as_ref());
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&wdir, None) {
                let _ = dialog.SetFolder(&item);
            }
        }

        let hwnd = HWND(hwnd_raw as *mut c_void);
        dialog.Show(Some(hwnd)).ok()?;
        let result = dialog.GetResult().ok()?;
        let pwstr = result.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let chosen = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const c_void));

        chosen.map(|raw| {
            let p = Path::new(&raw);
            let already_named = p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(APP_NAME));
            if already_named {
                raw
            } else {
                p.join(APP_NAME).to_string_lossy().into_owned()
            }
        })
    }
}

fn known_folder(id: &windows_core::GUID) -> Result<PathBuf, String> {
    ensure_com();
    unsafe {
        let pwstr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("Failed resolving Windows shell folder: {e}"))?;
        let s = pwstr
            .to_string()
            .map_err(|e| format!("Invalid shell folder path: {e}"))?;
        CoTaskMemFree(Some(pwstr.0 as *const c_void));
        Ok(PathBuf::from(s))
    }
}

fn create_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    work_dir: &Path,
    description: &str,
) -> Result<(), String> {
    ensure_com();
    if let Some(parent) = lnk_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating shortcut directory {}: {e}", parent.display()))?;
    }
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL)
            .map_err(|e| format!("Failed initializing ShellLink COM object: {e}"))?;
        let target_h = HSTRING::from(target_exe.to_string_lossy().as_ref());
        let dir_h = HSTRING::from(work_dir.to_string_lossy().as_ref());
        let desc_h = HSTRING::from(description);

        link.SetPath(&target_h)
            .map_err(|e| format!("Shortcut SetPath failed: {e}"))?;
        link.SetWorkingDirectory(&dir_h)
            .map_err(|e| format!("Shortcut SetWorkingDirectory failed: {e}"))?;
        link.SetDescription(&desc_h)
            .map_err(|e| format!("Shortcut SetDescription failed: {e}"))?;
        link.SetIconLocation(&target_h, 0)
            .map_err(|e| format!("Shortcut SetIconLocation failed: {e}"))?;

        let persist: IPersistFile = link
            .cast()
            .map_err(|e| format!("Shortcut IPersistFile cast failed: {e}"))?;
        let lnk_h = HSTRING::from(lnk_path.to_string_lossy().as_ref());
        persist
            .Save(&lnk_h, true)
            .map_err(|e| format!("Failed saving shortcut {}: {e}", lnk_path.display()))?;
    }
    Ok(())
}

fn register_native_messaging(install_dir: &Path) -> Result<Vec<String>, String> {
    let host_exe = install_dir.join("swiftfetch-native-host.exe");
    let ch_path = install_dir.join("signalfield.chromium.json");
    let ff_path = install_dir.join("signalfield.mozilla.json");

    let load = |template:&str| -> Result<serde_json::Value,String> {
        let mut manifest:serde_json::Value = serde_json::from_str(template).map_err(|e|format!("Invalid browser manifest: {e}"))?;
        manifest["path"] = json!(host_exe);
        Ok(manifest)
    };
    let ch_manifest=load(include_str!("../../src-tauri/windows/signalfield.chromium.json"))?;
    let ff_manifest=load(include_str!("../../src-tauri/windows/signalfield.mozilla.json"))?;
    let ch_bytes = serde_json::to_vec_pretty(&ch_manifest)
        .map_err(|e| format!("Failed building Chromium manifest: {e}"))?;
    let ff_bytes = serde_json::to_vec_pretty(&ff_manifest)
        .map_err(|e| format!("Failed building Firefox manifest: {e}"))?;

    fs::write(&ch_path, ch_bytes)
        .map_err(|e| format!("Failed writing {}: {e}", ch_path.display()))?;
    fs::write(&ff_path, ff_bytes)
        .map_err(|e| format!("Failed writing {}: {e}", ff_path.display()))?;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for (vendor, manifest_name) in NATIVE_VENDORS {
        let manifest_path = install_dir.join(manifest_name);
        let key_path = format!(r"Software\{vendor}\NativeMessagingHosts\{NATIVE_HOST_NAME}");
        for view in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
            let (subkey, _) = hkcu
                .create_subkey_with_flags(&key_path, KEY_WRITE | view)
                .map_err(|e| format!("Registry error for {key_path}: {e}"))?;
            subkey
                .set_value("", &manifest_path.to_string_lossy().as_ref())
                .map_err(|e| format!("Failed setting registry value for {key_path}: {e}"))?;
        }
    }

    Ok(vec![
        "signalfield.chromium.json".to_string(),
        "signalfield.mozilla.json".to_string(),
    ])
}

fn write_uninstall_entry(
    install_dir: &Path,
    version: &str,
    total_bytes: u64,
    uninstaller_exe: &Path,
) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey(UNINSTALL_REG_KEY)
        .map_err(|e| format!("Failed creating Uninstall registry key: {e}"))?;

    let app_exe = install_dir.join("IceField.exe");
    let size_kb = ((total_bytes / 1024).max(1)) as u32;

    key.set_value("DisplayName", &APP_NAME)
        .map_err(|e| format!("Failed writing DisplayName: {e}"))?;
    key.set_value("DisplayVersion", &version)
        .map_err(|e| format!("Failed writing DisplayVersion: {e}"))?;
    key.set_value("Publisher", &APP_NAME)
        .map_err(|e| format!("Failed writing Publisher: {e}"))?;
    key.set_value(
        "DisplayIcon",
        &format!("{},0", app_exe.to_string_lossy()),
    )
    .map_err(|e| format!("Failed writing DisplayIcon: {e}"))?;
    key.set_value("InstallLocation", &install_dir.to_string_lossy().as_ref())
        .map_err(|e| format!("Failed writing InstallLocation: {e}"))?;
    key.set_value(
        "UninstallString",
        &format!("\"{}\" --uninstall", uninstaller_exe.to_string_lossy()),
    )
    .map_err(|e| format!("Failed writing UninstallString: {e}"))?;
    key.set_value(
        "QuietUninstallString",
        &format!(
            "\"{}\" --uninstall --silent",
            uninstaller_exe.to_string_lossy()
        ),
    )
    .map_err(|e| format!("Failed writing QuietUninstallString: {e}"))?;
    key.set_value("NoModify", &1u32)
        .map_err(|e| format!("Failed writing NoModify: {e}"))?;
    key.set_value("NoRepair", &1u32)
        .map_err(|e| format!("Failed writing NoRepair: {e}"))?;
    key.set_value("EstimatedSize", &size_kb)
        .map_err(|e| format!("Failed writing EstimatedSize: {e}"))?;
    Ok(())
}

fn stop_running_processes() {
    for image in ["IceField.exe", "SignalField.exe", "swiftfetch-native-host.exe", "SwiftFetch.exe", "SwiftFetch-Ice.exe"] {
        let _ = Command::new("taskkill.exe")
            .args(["/F", "/IM", image, "/T"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    std::thread::sleep(std::time::Duration::from_millis(250));
}

fn cleanup_stale_install_artifacts(install_dir: &Path) {
    let _ = fs::remove_file(install_dir.join("uninstall.exe"));
    if let Ok(entries) = fs::read_dir(install_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("old")) {
                let _ = fs::remove_file(p);
            }
        }
    }
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = hkcu.delete_subkey_all(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\com.signalfield.app");
    let _ = hkcu.delete_subkey_all(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\SignalField");
    let _ = hkcu.delete_subkey_all(r"Software\SignalField");
    let _ = hkcu.delete_subkey_all(r"Software\IceField");
}

pub fn run_install<F>(
    install_dir: &Path,
    desktop_shortcut: bool,
    version: &str,
    payload: &[u8],
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u8, &'static str),
{
    on_progress(2, "Extracting IceField…");
    stop_running_processes();
    cleanup_stale_install_artifacts(install_dir);
    let mut last_pct: u8 = 2;

    let (total_bytes, mut files) = zip_extract::extract_payload(payload, install_dir, |done, total| {
        if total > 0 {
            let pct = ((done.saturating_mul(84) / total) as u8).saturating_add(2).min(86);
            if pct > last_pct {
                last_pct = pct;
                on_progress(pct, "Extracting IceField…");
            }
        }
    })?;

    on_progress(88, "Linking browser bridge…");
    let extra = register_native_messaging(install_dir)?;
    files.extend(extra);

    let uninstaller_dest = install_dir.join(UNINSTALL_EXE_NAME);
    if let Ok(self_exe) = std::env::current_exe() {
        let same_target = self_exe.eq(&uninstaller_dest);
        if !same_target {
            fs::copy(&self_exe, &uninstaller_dest)
                .map_err(|e| format!("Could not write uninstaller: {e}"))?;
        }
        files.push(UNINSTALL_EXE_NAME.to_string());
    }

    on_progress(93, "Registering application…");
    write_uninstall_entry(install_dir, version, total_bytes, &uninstaller_dest)?;

    on_progress(96, "Creating shortcuts…");
    let target_exe = install_dir.join("IceField.exe");
    let programs_dir = known_folder(&FOLDERID_Programs)?;
    let start_lnk = programs_dir.join("IceField.lnk");
    create_shortcut(
        &start_lnk,
        &target_exe,
        install_dir,
        "High-speed parallel transfer and resume utility",
    )?;

    if desktop_shortcut {
        let desktop_dir = known_folder(&FOLDERID_Desktop)?;
        let desk_lnk = desktop_dir.join("IceField.lnk");
        create_shortcut(
            &desk_lnk,
            &target_exe,
            install_dir,
            "High-speed parallel transfer and resume utility",
        )?;
    }

    let manifest = InstallManifest {
        install_dir: install_dir.to_string_lossy().into_owned(),
        files,
        desktop_shortcut,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| format!("Failed writing install receipt: {e}"))?;
    let _ = fs::write(install_dir.join(INSTALL_MANIFEST_NAME), manifest_bytes);

    on_progress(100, "IceField is ready");
    Ok(())
}

pub fn run_uninstall(silent: bool) -> Result<(), String> {
    stop_running_processes();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let mut install_dir = hkcu
        .open_subkey(UNINSTALL_REG_KEY)
        .ok()
        .and_then(|k| k.get_value::<String, _>("InstallLocation").ok())
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty());

    if install_dir.is_none() {
        if let Ok(exe) = std::env::current_exe() {
            if exe
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(UNINSTALL_EXE_NAME))
            {
                install_dir = exe.parent().map(|p| p.to_path_buf());
            }
        }
    }
    let install_dir = install_dir.unwrap_or_else(default_install_dir);

    // 1. Remove shortcuts cleanly via COM shell folders
    if let Ok(programs) = known_folder(&FOLDERID_Programs) {
        let _ = fs::remove_file(programs.join("IceField.lnk"));
        let _ = fs::remove_file(programs.join("SignalField.lnk"));
    }
    if let Ok(desktop) = known_folder(&FOLDERID_Desktop) {
        let _ = fs::remove_file(desktop.join("IceField.lnk"));
        let _ = fs::remove_file(desktop.join("SignalField.lnk"));
    }

    // 2. Remove Native Messaging Host registry keys in both 32-bit and 64-bit views
    for (vendor, name) in NATIVE_VENDORS {
        let parent_path=format!(r"Software\{vendor}\NativeMessagingHosts");
        for view in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
            if let Ok(parent)=hkcu.open_subkey_with_flags(&parent_path,KEY_READ|KEY_WRITE|view) {
                let current=parent.open_subkey_with_flags(NATIVE_HOST_NAME,KEY_READ|view).ok().and_then(|key|key.get_value::<String,_>("").ok());
                if current.is_some_and(|p|p.eq_ignore_ascii_case(&install_dir.join(name).to_string_lossy())) {
                    let _=parent.delete_subkey(NATIVE_HOST_NAME);
                }
            }
        }
    }

    // 3. Remove Windows Uninstall registration
    let _ = hkcu.delete_subkey_all(UNINSTALL_REG_KEY);

    // 4. Delete installed SignalField files using receipt (falling back to known artifacts)
    let self_exe = std::env::current_exe().ok();
    let manifest_path = install_dir.join(INSTALL_MANIFEST_NAME);
    let recorded_files: Vec<String> = fs::read(&manifest_path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<InstallManifest>(&raw).ok())
        .map(|m| m.files)
        .unwrap_or_else(|| {
            vec![
                "IceField.exe".into(),
                "swiftfetch-native-host.exe".into(),
                "native-host.template.json".into(),
                "signalfield.chromium.json".into(),
                "signalfield.mozilla.json".into(),
                "Register Browser Connection.cmd".into(),
                "icon.png".into(),
            ]
        });

    for rel in recorded_files {
        let target = install_dir.join(&rel);
        if self_exe.as_ref().is_some_and(|s| s == &target) {
            continue;
        }
        let _ = fs::remove_file(&target);
    }
    cleanup_stale_install_artifacts(&install_dir);
    let _ = fs::remove_dir_all(install_dir.join("browser-extension"));
    let _ = fs::remove_dir_all(install_dir.join("browser-extension-firefox"));
    let _ = fs::remove_file(&manifest_path);

    // Clean empty directory or schedule hidden post-exit cleanup of locked self-uninstaller exe
    let running_inside_install_dir = self_exe
        .as_ref()
        .and_then(|s| s.parent())
        .is_some_and(|p| p == install_dir);

    if running_inside_install_dir {
        if let Some(exe_path) = self_exe {
            let cmd_line = format!(
                "ping -n 2 127.0.0.1 >nul & del /f /q \"{}\" & rmdir \"{}\"",
                exe_path.to_string_lossy(),
                install_dir.to_string_lossy()
            );
            let _ = Command::new("cmd.exe")
                .args(["/c", &cmd_line])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }
    } else {
        let _ = fs::remove_file(install_dir.join(UNINSTALL_EXE_NAME));
        let _ = fs::remove_dir(&install_dir);
    }

    if !silent {
        show_info("IceField Uninstall", "IceField has been uninstalled from this computer.");
    }
    Ok(())
}

pub fn open_shell_target(target: &str) -> Result<(), String> {
    let op = wide_z("open");
    let file = wide_z(target);
    let hinst = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (hinst.0 as isize) <= 32 {
        return Err(format!("Windows could not open {target}"));
    }
    Ok(())
}

pub fn launch_installed_app(install_dir: &Path) -> Result<(), String> {
    let exe = install_dir.join("IceField.exe");
    if !exe.is_file() {
        return Err(format!("Could not locate {}", exe.display()));
    }
    Command::new(&exe)
        .current_dir(install_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed launching IceField: {e}"))?;
    Ok(())
}

pub fn show_info(title: &str, msg: &str) {
    let wmsg = wide_z(msg);
    let wtitle = wide_z(title);
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(wmsg.as_ptr()),
            PCWSTR(wtitle.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn show_error(title: &str, msg: &str) {
    let wmsg = wide_z(msg);
    let wtitle = wide_z(title);
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(wmsg.as_ptr()),
            PCWSTR(wtitle.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn ask_yes_no(title: &str, msg: &str) -> bool {
    let wmsg = wide_z(msg);
    let wtitle = wide_z(title);
    let res = unsafe {
        MessageBoxW(
            None,
            PCWSTR(wmsg.as_ptr()),
            PCWSTR(wtitle.as_ptr()),
            MB_YESNO | MB_ICONINFORMATION,
        )
    };
    res == IDYES
}
