use std::env;
use std::fs;
use std::path::Path;

const FALLBACK_STORE_URL: &str =
    "https://chromewebstore.google.com/detail/signalfield/odomcleifglpabckcoimdofackljkcne";

/// Minimal valid 22-byte empty ZIP End-of-Central-Directory record so `cargo check`
/// works cleanly even before release artifacts are packaged into `assets/payload.zip`.
const EMPTY_ZIP: [u8; 22] = [
    0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = *chunk.get(1).unwrap_or(&0) as usize;
        let b2 = *chunk.get(2).unwrap_or(&0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((b1 & 0x0f) << 2) | (b2 >> 6)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[b2 & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

fn read_app_version() -> String {
    let fallback = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.16".to_string());
    let conf_path = Path::new("../src-tauri/tauri.conf.json");
    let Ok(raw) = fs::read_to_string(conf_path) else {
        return fallback;
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("\"version\"") {
            if let Some((_, val)) = rest.split_once(':') {
                let cleaned = val.trim().trim_end_matches(',').trim_matches('"');
                if !cleaned.is_empty() {
                    return cleaned.to_string();
                }
            }
        }
    }
    fallback
}

/// Packs a dotted version string like `"0.1.18"` into the 64-bit Windows `FILEVERSION`/`PRODUCTVERSION` format.
fn pack_win_version(version: &str) -> u64 {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.').map(|s| s.parse::<u16>().unwrap_or(0));
    let major = u64::from(parts.next().unwrap_or(0));
    let minor = u64::from(parts.next().unwrap_or(0));
    let patch = u64::from(parts.next().unwrap_or(0));
    let build = u64::from(parts.next().unwrap_or(0));
    (major << 48) | (minor << 32) | (patch << 16) | build
}

fn read_store_url() -> String {
    let ts_path = Path::new("../src/constants.ts");
    if let Ok(raw) = fs::read_to_string(ts_path) {
        if let Some((_, rhs)) = raw.split_once("CHROME_WEB_STORE_URL") {
            if let Some((_, quoted)) = rhs.split_once('"') {
                if let Some((url, _)) = quoted.split_once('"') {
                    if url.starts_with("https://") || url.starts_with("http://") {
                        return url.to_string();
                    }
                }
            }
        }
    }
    FALLBACK_STORE_URL.to_string()
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/icon.png");
    println!("cargo:rerun-if-changed=assets/payload.zip");
    println!("cargo:rerun-if-changed=ui/index.html");
    println!("cargo:rerun-if-changed=../src-tauri/tauri.conf.json");
    println!("cargo:rerun-if-changed=../src/constants.ts");

    let version = read_app_version();
    let store_url = read_store_url();
    println!("cargo:rustc-env=SF_APP_VERSION={version}");
    println!("cargo:rustc-env=SF_STORE_URL={store_url}");

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR missing");
    let out_payload = Path::new(&out_dir).join("payload.zip");
    let src_payload = Path::new("assets/payload.zip");
    let profile = env::var("PROFILE").unwrap_or_default();
    if src_payload.is_file() {
        let len = fs::metadata(src_payload).map(|m| m.len()).unwrap_or(0);
        if profile == "release" && len < 1024 {
            panic!("installer/assets/payload.zip is too small ({len} bytes) for a release installer!");
        }
        fs::copy(src_payload, &out_payload).expect("Failed to copy payload.zip to OUT_DIR");
    } else if profile == "release" {
        panic!("Missing installer/assets/payload.zip! Run scripts/build-installer.mjs to bundle SignalField.");
    } else {
        fs::write(&out_payload, EMPTY_ZIP).expect("Failed to write placeholder payload.zip");
        println!("cargo:warning=installer/assets/payload.zip not packaged yet; using empty placeholder for check.");
    }

    let html_raw = fs::read_to_string("ui/index.html").expect("Failed to read ui/index.html");
    let icon_uri = if let Ok(png_bytes) = fs::read("assets/icon.png") {
        format!("data:image/png;base64,{}", encode_base64(&png_bytes))
    } else {
        String::new()
    };
    let inlined_html = html_raw
        .replace("{{ICON_SRC}}", &icon_uri)
        .replace("{{APP_VERSION}}", &version);
    fs::write(Path::new(&out_dir).join("index.html"), inlined_html)
        .expect("Failed to write OUT_DIR/index.html");

    #[cfg(target_os = "windows")]
    {
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") && profile == "release" {
            for flag in [
                "/NODEFAULTLIB:libvcruntimed.lib",
                "/NODEFAULTLIB:vcruntime.lib",
                "/NODEFAULTLIB:vcruntimed.lib",
                "/NODEFAULTLIB:libcmtd.lib",
                "/NODEFAULTLIB:msvcrt.lib",
                "/NODEFAULTLIB:msvcrtd.lib",
                "/NODEFAULTLIB:libucrt.lib",
                "/NODEFAULTLIB:libucrtd.lib",
                "/DEFAULTLIB:libcmt.lib",
                "/DEFAULTLIB:libvcruntime.lib",
                "/DEFAULTLIB:ucrt.lib",
            ] {
                println!("cargo:rustc-link-arg={flag}");
            }
        }
        let packed_version = pack_win_version(&version);
        let mut res = tauri_winres::WindowsResource::new();
        if Path::new("assets/icon.ico").is_file() {
            res.set_icon("assets/icon.ico");
        }
        res.set("ProductName", "SignalField Setup")
            .set("FileDescription", "SignalField Installer")
            .set("CompanyName", "SignalField")
            .set("FileVersion", &version)
            .set("ProductVersion", &version)
            .set_version_info(tauri_winres::VersionInfo::FILEVERSION, packed_version)
            .set_version_info(tauri_winres::VersionInfo::PRODUCTVERSION, packed_version)
            .set_manifest(
                r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*" />
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>"#,
            );
        if let Err(err) = res.compile() {
            println!("cargo:warning=tauri-winres skipped resource compilation: {err}");
        }
    }
}
