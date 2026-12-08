use super::{CHROMIUM_ALLOWED_ORIGINS, FIREFOX_ID, HOST_NAME};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::{fs, path::Path};
pub fn manifest(host: &Path, firefox: bool) -> Value {
    let mut m: Value = serde_json::from_str(if firefox {include_str!("../../src-tauri/windows/signalfield.mozilla.json")} else {include_str!("../../src-tauri/windows/signalfield.chromium.json")}).expect("bundled browser manifest");
    m["path"] = json!(host);
    m["name"] = json!(HOST_NAME);
    if firefox {
        m.as_object_mut().unwrap().remove("allowed_origins");
        m["allowed_extensions"] = json!([FIREFOX_ID])
    } else {
        m["allowed_origins"] = json!(CHROMIUM_ALLOWED_ORIGINS)
    }
    m
}
fn save(path: &Path, manifest: &Value) -> Result<()> {
    fs::create_dir_all(path.parent().context("Missing manifest folder")?)?;
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&tmp, serde_json::to_vec_pretty(manifest)?)?;
    fs::rename(tmp, path)?;
    let saved: Value = serde_json::from_reader(fs::File::open(path)?)?;
    anyhow::ensure!(
        saved == *manifest,
        "Native messaging manifest did not match the registered executable and extension"
    );
    Ok(())
}
#[cfg(windows)]
fn windows_manifest_path(host: &Path, firefox: bool) -> Result<std::path::PathBuf> {
    let adjacent = host.with_file_name(if firefox { "signalfield.mozilla.json" } else { "signalfield.chromium.json" });
    if adjacent.is_file() { return Ok(adjacent); }
    Ok(dirs::data_local_dir()
        .context("Missing user data folder")?
        .join("SwiftFetch")
        .join("NativeMessagingHosts")
        .join(if firefox {
            "signalfield.mozilla.json"
        } else {
            "signalfield.chromium.json"
        }))
}
#[cfg(windows)]
pub fn verify_windows_registration(host: &Path, firefox: bool) -> Result<()> {
    let saved: Value = serde_json::from_reader(
        fs::File::open(windows_manifest_path(host, firefox)?)
            .context("Cannot read SignalField's registered native manifest")?,
    )?;
    anyhow::ensure!(
        saved == manifest(host, firefox),
        "SignalField's native manifest does not match this executable or extension ID"
    );
    Ok(())
}
#[cfg(windows)]
pub fn write_installed_manifests(host: &Path) -> Result<()> {
    for (name, firefox) in [("signalfield.chromium.json", false), ("signalfield.mozilla.json", true)] {
        save(&host.with_file_name(name), &manifest(host, firefox))?;
    }
    Ok(())
}
#[cfg(target_os = "macos")]
const MACOS_CHROMIUM_VENDORS: [&str; 5] = [
    "Google/Chrome",
    "BraveSoftware/Brave-Browser",
    "Microsoft Edge",
    "Chromium",
    "Arc/User Data",
];

#[cfg(target_os = "macos")]
pub fn macos_chromium_manifest(host: &Path) -> Value {
    json!({
        "name": HOST_NAME,
        "description": "SignalField Native Messaging Host",
        "path": host,
        "type": "stdio",
        "allowed_origins": [
            format!("chrome-extension://{}/", super::CHROMIUM_ID)
        ]
    })
}

#[cfg(target_os = "macos")]
fn install_macos_in(host: &Path, app_support_root: &Path, chromium: &Value) -> Result<()> {
    let firefox = manifest(host, true);
    let file = format!("{HOST_NAME}.json");
    for vendor in MACOS_CHROMIUM_VENDORS {
        save(
            &app_support_root
                .join(vendor)
                .join("NativeMessagingHosts")
                .join(&file),
            chromium,
        )?;
    }
    save(
        &app_support_root
            .join("Mozilla/NativeMessagingHosts")
            .join(file),
        &firefox,
    )?;
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn install_macos_app_host(host: &Path) -> Result<()> {
    let app_support_root = dirs::home_dir()
        .context("Missing home folder")?
        .join("Library/Application Support");
    let chromium = macos_chromium_manifest(host);
    install_macos_in(host, &app_support_root, &chromium)
}

pub fn install(host: &Path) -> Result<()> {
    let chromium = manifest(host, false);
    let firefox = manifest(host, true);
    #[cfg(windows)]
    {
        use anyhow::ensure;
        use std::os::windows::process::CommandExt;
        let ch = windows_manifest_path(host, false)?;
        let ff = windows_manifest_path(host, true)?;
        save(&ch, &chromium)?;
        save(&ff, &firefox)?;
        let reg = std::path::PathBuf::from(
            std::env::var_os("SystemRoot").context("Missing Windows directory")?,
        )
        .join("System32/reg.exe");
        for (vendor, file) in [
            (r"Google\Chrome", &ch),
            (r"Microsoft\Edge", &ch),
            (r"BraveSoftware\Brave-Browser", &ch),
            ("Mozilla", &ff),
        ] {
            let key = format!(r"HKCU\Software\{vendor}\NativeMessagingHosts\{HOST_NAME}");
            for view in ["/reg:32", "/reg:64"] {
                let out = std::process::Command::new(&reg)
                    .creation_flags(0x08000000)
                    .args(["add", &key, "/ve", "/t", "REG_SZ", "/d"])
                    .arg(file)
                    .args(["/f", view])
                    .output()?;
                ensure!(
                    out.status.success(),
                    "Windows refused registration for {vendor} ({view})"
                );
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let root = dirs::home_dir()
            .context("Missing home folder")?
            .join("Library/Application Support");
        let _ = firefox;
        install_macos_in(host, &root, &chromium)?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let (root, vendors, ff) = (
            dirs::config_dir().context("Missing config folder")?,
            [
                "google-chrome",
                "microsoft-edge",
                "BraveSoftware/Brave-Browser",
                "chromium",
            ],
            dirs::home_dir()
                .context("Missing home folder")?
                .join(".mozilla/native-messaging-hosts"),
        );
        let file = format!("{HOST_NAME}.json");
        for v in vendors {
            save(
                &root.join(v).join("NativeMessagingHosts").join(&file),
                &chromium,
            )?
        }
        save(&ff.join(file), &firefox)?;
    }
    Ok(())
}

pub fn uninstall(host:&Path)->Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let reg=std::path::PathBuf::from(std::env::var_os("SystemRoot").context("Missing Windows directory")?).join("System32/reg.exe");
        for (vendor,firefox) in [(r"Google\Chrome",false),(r"Microsoft\Edge",false),(r"BraveSoftware\Brave-Browser",false),("Mozilla",true)] {
            let file=windows_manifest_path(host,firefox)?;
            if !owned_manifest(&file,host) {continue;}
            let key=format!(r"HKCU\Software\{vendor}\NativeMessagingHosts\{HOST_NAME}");
            for view in ["/reg:32","/reg:64"] {
                let out=std::process::Command::new(&reg).creation_flags(0x08000000).args(["query",&key,"/ve",view]).output()?;
                if out.status.success() && String::from_utf8_lossy(&out.stdout).lines().any(|line|line.split_once("REG_SZ").is_some_and(|(_,path)|path.trim().eq_ignore_ascii_case(&file.to_string_lossy()))) {
                    anyhow::ensure!(std::process::Command::new(&reg).creation_flags(0x08000000).args(["delete",&key,"/f",view]).output()?.status.success(),"Could not unregister {vendor}");
                }
            }
        }
        for firefox in [false,true] {
            let path=windows_manifest_path(host,firefox)?;
            if owned_manifest(&path,host){fs::remove_file(path)?;}
        }
    }
    #[cfg(target_os="macos")]
    {
        let root=dirs::home_dir().context("Missing home folder")?.join("Library/Application Support");
        for vendor in MACOS_CHROMIUM_VENDORS.into_iter().chain(["Mozilla"]) {
            let file=root.join(vendor).join("NativeMessagingHosts").join(format!("{HOST_NAME}.json"));
            if owned_manifest(&file,host) {fs::remove_file(file)?;}
        }
    }
    Ok(())
}
#[cfg(any(windows,target_os="macos"))]
fn owned_manifest(file:&Path,host:&Path)->bool {
    fs::read(file).ok().and_then(|s|serde_json::from_slice::<Value>(&s).ok()).is_some_and(|m| m["name"]==HOST_NAME && m["path"].as_str().is_some_and(|p|Path::new(p)==host))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persisted_chromium_manifest_points_to_the_selected_executable() {
        let host = std::env::var_os("SWIFTFETCH_TEST_HOST")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_exe().unwrap());
        assert!(host.is_absolute() && host.is_file());
        let file =
            std::env::temp_dir().join(format!("swiftfetch-manifest-{}.json", uuid::Uuid::new_v4()));
        save(&file, &manifest(&host, false)).unwrap();
        let actual: Value = serde_json::from_reader(fs::File::open(&file).unwrap()).unwrap();
        fs::remove_file(file).unwrap();
        assert_eq!(actual["path"], host.to_str().unwrap());
        assert_eq!(
            actual["allowed_origins"],
            json!(CHROMIUM_ALLOWED_ORIGINS)
        );
    }
    #[test]
    fn manifests_bind_a_single_extension_to_the_exact_binary() {
        let file = std::env::temp_dir()
            .join("a folder")
            .join("swiftfetch-native-host");
        for firefox in [false, true] {
            let m = manifest(&file, firefox);
            assert_eq!(m["path"], file.to_str().unwrap());
            assert_eq!(m["name"], HOST_NAME);
            assert_eq!(m["type"], "stdio");
            if firefox {
                assert_eq!(m["allowed_extensions"], json!([FIREFOX_ID]));
                assert!(m.get("allowed_origins").is_none());
            } else {
                assert_eq!(
                    m["allowed_origins"],
                    json!(CHROMIUM_ALLOWED_ORIGINS)
                );
                assert!(m.get("allowed_extensions").is_none());
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_registration_writes_manifest_to_all_chromium_dirs() {
        let root = std::env::temp_dir().join(format!("sf-macos-reg-{}", uuid::Uuid::new_v4()));
        let host = Path::new("/Applications/SignalField.app/Contents/MacOS/SignalField");
        let manifest = macos_chromium_manifest(host);
        install_macos_in(host, &root, &manifest).unwrap();

        for vendor in [
            "Google/Chrome",
            "BraveSoftware/Brave-Browser",
            "Microsoft Edge",
            "Chromium",
            "Arc/User Data",
        ] {
            let file = root
                .join(vendor)
                .join("NativeMessagingHosts")
                .join("app.swiftfetch.ice.json");
            assert!(file.is_file(), "missing manifest for {vendor}");
            let saved: Value = serde_json::from_reader(fs::File::open(&file).unwrap()).unwrap();
            assert_eq!(saved["name"], "app.swiftfetch.ice");
            assert_eq!(saved["description"], "SignalField Native Messaging Host");
            assert_eq!(
                saved["path"],
                "/Applications/SignalField.app/Contents/MacOS/SignalField"
            );
            assert_eq!(saved["type"], "stdio");
            assert_eq!(
                saved["allowed_origins"],
                json!(["chrome-extension://odomcleifglpabckcoimdofackljkcne/"])
            );
        }
        let _ = fs::remove_dir_all(&root);
    }
}
