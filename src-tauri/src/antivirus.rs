use crate::engine::{disk, Engine};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, SqlitePool};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tauri::{Manager, State};
use tokio::io::{AsyncRead, AsyncReadExt};

#[derive(Clone, Serialize, Deserialize, FromRow)]
pub struct Settings {
    pub close_hud: bool,
    pub show_popup: bool,
    pub auto_scan: bool,
    pub chime: bool,
    pub custom_exe: String,
    pub custom_args: String,
    pub threat_codes: String,
    pub vt_enabled: bool,
}
pub async fn settings(db: &SqlitePool) -> Result<Settings> {
    Ok(
        sqlx::query_as("SELECT * FROM completion_settings WHERE id=1")
            .fetch_one(db)
            .await?,
    )
}
fn secret() -> keyring::Result<keyring::Entry> {
    keyring::Entry::new("SwiftFetch Ice", "VirusTotal API key")
}
#[tauri::command]
pub async fn av_settings(e: State<'_, Engine>) -> Result<Settings, String> {
    settings(&e.db).await.map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn save_av_settings(
    window: tauri::WebviewWindow,
    e: State<'_, Engine>,
    mut options: Settings,
    api_key: Option<String>,
) -> Result<(), String> {
    if window.label() != "completion-settings" {
        return Err("Open completion settings to make this change.".into());
    }
    let result: Result<()> = async {
        let args:Vec<String>=serde_json::from_str(&options.custom_args).context("Enter one scanner argument per line")?;
        let codes:Vec<i32>=serde_json::from_str(&options.threat_codes).context("Invalid detection exit codes")?;
        options.custom_exe=options.custom_exe.trim().to_owned();
        ensure!(codes.iter().all(|v|*v>0) && codes.len()<=32,"Use positive detection exit codes.");
        if !options.custom_exe.is_empty(){
            let exe=Path::new(&options.custom_exe);
            ensure!(exe.is_absolute() && exe.is_file(),"Select an existing scanner executable using its full path.");
            #[cfg(windows)] ensure!(exe.extension().is_some_and(|s|s.eq_ignore_ascii_case("exe") || s.eq_ignore_ascii_case("com")),"Choose an .exe or .com scanner.");
            ensure!(args.iter().any(|s|s.contains("{file}")) || (args.is_empty() && known_scanner(exe, "{file}").is_some()),
                "Include {file} in the scanner arguments.",file="{file}");
        }
        if let Some(key)=api_key {
            let enabled=!key.trim().is_empty();
            tokio::task::spawn_blocking(move ||->Result<()> {
                let entry=secret()?;
                if enabled { entry.set_password(key.trim())?; }
                else if let Err(e)=entry.delete_credential(){ if !matches!(e,keyring::Error::NoEntry){return Err(e.into())} }
                Ok(())
            }).await??;
            options.vt_enabled=enabled;
        } else {options.vt_enabled=settings(&e.db).await?.vt_enabled;}
        sqlx::query("UPDATE completion_settings SET close_hud=?,show_popup=?,auto_scan=?,chime=?,custom_exe=?,custom_args=?,threat_codes=?,vt_enabled=? WHERE id=1")
        .bind(options.close_hud).bind(options.show_popup).bind(options.auto_scan).bind(options.chime)
        .bind(options.custom_exe).bind(options.custom_args).bind(options.threat_codes).bind(options.vt_enabled).execute(&e.db).await?;
        Ok(())
    }.await;
    result.map_err(|e| e.to_string())
}

struct Scanner {
    name: String,
    exe: PathBuf,
    args: Vec<String>,
    codes: Vec<i32>,
}
#[cfg(windows)]
fn installations(base: PathBuf, exe: &str) -> Vec<PathBuf> {
    std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join(exe))
        .filter(|p| p.is_file())
        .collect()
}
fn known_scanner(exe: &Path, file: &str) -> Option<Scanner> {
    #[cfg(not(windows))]
    { let _ = (exe, file); return None; }
    #[cfg(windows)]
    {
        let name = exe.file_name()?.to_str()?.to_ascii_lowercase();
        let (name, args, codes) = match name.as_str() {
            "avp.com" => ("Kaspersky", vec!["SCAN", file], vec![101, 102]),
            "mpcmdrun.exe" => ("Microsoft Defender", vec!["-Scan", "-ScanType", "3", "-File", file, "-DisableRemediation"], vec![]),
            _ => return None,
        };
        Some(Scanner { name: name.into(), exe: exe.to_owned(),
            args: args.into_iter().map(str::to_owned).collect(), codes })
    }
}

fn autodetect(file: &str) -> Vec<Scanner> {
    #[cfg(not(windows))]
    let _ = file;
    #[allow(unused_mut)]
    let mut list = Vec::new();
    #[cfg(windows)]
    {
        let mut locations: Vec<PathBuf> = Vec::new();
        for key in ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"] {
            if let Some(dir) = std::env::var_os(key).map(PathBuf::from) {
                if !locations.iter().any(|existing| existing == &dir) {
                    locations.push(dir);
                }
            }
        }
        let mut kaspersky: Vec<PathBuf> = locations
            .iter()
            .flat_map(|base| {
                ["Kaspersky Lab", "Kaspersky"]
                    .into_iter()
                    .flat_map(|folder| installations(base.join(folder), "avp.com"))
            })
            .collect();
        kaspersky.sort();
        if let Some(exe) = kaspersky.pop() {
            list.extend(known_scanner(&exe, file));
        }
        let mut versions = std::env::var_os("ProgramData")
            .map(|d| {
                installations(
                    PathBuf::from(d).join("Microsoft/Windows Defender/Platform"),
                    "MpCmdRun.exe",
                )
            })
            .unwrap_or_default();
        versions.sort_by_key(|p| {
            p.parent()
                .and_then(Path::file_name)
                .unwrap_or_default()
                .to_string_lossy()
                .split(|c: char| !c.is_ascii_digit())
                .filter_map(|v| v.parse::<u64>().ok())
                .collect::<Vec<_>>()
        });
        if let Some(exe) = versions.pop().or_else(|| {
            locations
                .iter()
                .map(|d| d.join("Windows Defender/MpCmdRun.exe"))
                .find(|p| p.is_file())
        }) {
            list.extend(known_scanner(&exe, file));
        }
    }
    list
}

fn scanners(config: &Settings, file: &Path) -> Result<Vec<Scanner>> {
    let path = crate::completion::shell_path(file)?;
    if config.custom_exe.is_empty() {
        return Ok(autodetect(&path));
    }
    let exe = PathBuf::from(&config.custom_exe);
    let args: Vec<String> = serde_json::from_str(&config.custom_args)?;
    if args.is_empty() {
        if let Some(scanner) = known_scanner(&exe, &path) {
            return Ok(vec![scanner]);
        }
    }
    Ok(vec![Scanner {
        name: "Custom antivirus".into(),
        exe,
        args: args.iter().map(|arg| arg.replace("{file}", &path)).collect(),
        codes: serde_json::from_str(&config.threat_codes)?,
    }])
}

#[derive(Serialize)]
pub struct DetectedScanner {
    name: String,
    path: PathBuf,
}

#[tauri::command]
pub async fn detect_av_scanners() -> Result<Vec<DetectedScanner>, String> {
    tokio::task::spawn_blocking(|| autodetect("{file}").into_iter()
        .map(|scanner| DetectedScanner { name: scanner.name, path: scanner.exe }).collect())
        .await.map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn browse_av_scanner(window: tauri::WebviewWindow) -> Result<Option<String>, String> {
    if window.label() != "completion-settings" {
        return Err("Open Completion settings to choose a scanner.".into());
    }
    #[cfg(not(windows))]
    return Err("Enter the full path to your command-line scanner.".into());
    #[cfg(windows)]
    {
        let shell = PathBuf::from(std::env::var_os("SystemRoot").ok_or("Windows folder unavailable")?)
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let script = concat!(
            "Add-Type -AssemblyName System.Windows.Forms; ",
            "$owner=New-Object Windows.Forms.Form; $owner.TopMost=$true; ",
            "$dialog=New-Object Windows.Forms.OpenFileDialog; ",
            "$dialog.Title='Choose a command-line antivirus scanner'; ",
            "$dialog.Filter='Antivirus scanner (*.exe;*.com)|*.exe;*.com'; ",
            "$dialog.CheckFileExists=$true; ",
            "try { if ($dialog.ShowDialog($owner) -eq 'OK') { ",
            "[Console]::OutputEncoding=New-Object Text.UTF8Encoding($false); ",
            "[Console]::Write($dialog.FileName) } } finally { $dialog.Dispose(); $owner.Dispose() }"
        );
        let output = tokio::process::Command::new(shell)
            .creation_flags(0x08000000)
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .output().await.map_err(|_| "The file picker could not open. Enter the scanner path directly.".to_owned())?;
        if !output.status.success() {
            return Err("The file picker could not open. Enter the scanner path directly.".into());
        }
        let path = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
        Ok((!path.is_empty()).then_some(path))
    }
}

#[derive(Clone, Debug)]
struct Verdict {
    status: &'static str,
    engine: String,
    details: String,
}
fn verdict(status: &'static str, engine: &str, details: impl Into<String>) -> Verdict {
    Verdict {
        status,
        engine: engine.into(),
        details: details.into(),
    }
}
fn classify(name: &str, code: Option<i32>, output: &str, codes: &[i32]) -> Verdict {
    let threat = output.lines().map(str::trim).find(|line| {
        let text = line.to_ascii_lowercase();
        let pair = text.split_once(':');
        pair.is_some_and(|(label, value)| {
            matches!(
                label.trim(),
                "threat" | "threat name" | "threat detected" | "threatname" | "detection name"
            ) && !matches!(value.trim(), "" | "none" | "0" | "not found" | "no threats")
        }) || pair.is_some_and(|(k, v)| {
            matches!(k.trim(), "threats found" | "threats detected")
                && v.trim().parse::<u64>().is_ok_and(|n| n > 0)
        }) || (name == "Custom antivirus" && text.ends_with(" found") && text.contains(": "))
            || text.starts_with("threat detected on ")
            || text.starts_with("threat detected in ")
            || (name == "Kaspersky" && text.contains("detected:"))
    });
    if code.is_some_and(|c| codes.contains(&c))
        || name == "Microsoft Defender" && code == Some(2) && threat.is_some()
    {
        return verdict(
            "threat",
            name,
            threat
                .unwrap_or("The scanner reported a threat in this file.")
                .chars()
                .take(450)
                .collect::<String>(),
        );
    }
    if code == Some(0) {
        return verdict("clean", name, "No threats reported.");
    }
    let last = output
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    verdict(
        "unavailable",
        name,
        format!(
            "Scan did not complete (exit {}). {}",
            code.map_or("unknown".into(), |v| v.to_string()),
            last.chars().take(240).collect::<String>()
        ),
    )
}
// Drain both pipes even when retaining only a bounded diagnostic buffer.
async fn capture(mut stream: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
    let mut buf = [0; 8192];
    let mut output = Vec::new();
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        output.extend_from_slice(&buf[..n.min(131072 - output.len())]);
    }
    Ok(output)
}
fn decode(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.get(1) == Some(&0) {
        String::from_utf16_lossy(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&b| u16::from_le_bytes(b))
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}
async fn run_cli(s: &Scanner) -> Result<Verdict> {
    let mut cmd = tokio::process::Command::new(&s.exe);
    cmd.args(&s.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let mut child = cmd.spawn().context("Scanner could not start")?;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let (status, a, b) = tokio::time::timeout(
        Duration::from_secs(900),
        futures_util::future::try_join3(child.wait(), capture(out), capture(err)),
    )
    .await
    .context("Scanner timed out")??;
    Ok(classify(
        &s.name,
        status.code(),
        &format!("{}\n{}", decode(&a), decode(&b)),
        &s.codes,
    ))
}
async fn vt(path: &Path) -> Result<Verdict> {
    let file = path.to_owned();
    let hash = tokio::task::spawn_blocking(move || -> Result<String> {
        let mut src = std::fs::File::open(file)?;
        let mut hash = Sha256::new();
        std::io::copy(&mut src, &mut hash)?;
        Ok(format!("{:x}", hash.finalize()))
    })
    .await??;
    let key = tokio::task::spawn_blocking(|| secret()?.get_password()).await??;
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(18))
        .build()?
        .get(format!("https://www.virustotal.com/api/v3/files/{hash}"))
        .header("x-apikey", key)
        .send()
        .await?;
    if !response.status().is_success() {
        return Ok(verdict(
            "unavailable",
            "VirusTotal",
            match response.status().as_u16() {
                404 => "No report for this SHA-256.".into(),
                429 => "VirusTotal rate limit reached.".into(),
                c => format!("Lookup returned HTTP {c}."),
            },
        ));
    }
    let data: serde_json::Value = serde_json::from_slice(&response.bytes().await?)?;
    let stats = data
        .pointer("/data/attributes/last_analysis_stats")
        .context("Missing VirusTotal analysis")?;
    let n = |name: &str| stats[name].as_u64().unwrap_or(0);
    let flagged = n("malicious") + n("suspicious");
    let total = flagged + n("harmless") + n("undetected");
    Ok(verdict(
        if flagged > 0 {
            "threat"
        } else if total > 0 {
            "clean"
        } else {
            "unavailable"
        },
        "VirusTotal",
        format!("{flagged} / {total} flagged (SHA-256 lookup)."),
    ))
}
fn combine(local: Verdict, remote: Verdict) -> Verdict {
    let state = if local.status == "threat" || remote.status == "threat" {
        "threat"
    } else if local.status == "clean" {
        "clean"
    } else {
        "unavailable"
    };
    verdict(
        state,
        &format!("{} + VirusTotal", local.engine),
        format!("{} {}", local.details, remote.details),
    )
}

pub(crate) async fn scan(db: &SqlitePool, id: i64, path: &str) -> Result<String> {
    // One scanner per path, shared by the completion worker and UI retries.
    static LOCKS: std::sync::LazyLock<
        std::sync::Mutex<
            std::collections::HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>,
        >,
    > = std::sync::LazyLock::new(Default::default);
    let lock = {
        let mut locks = LOCKS.lock().unwrap();
        locks.retain(|_, v| v.strong_count() > 0);
        let lock = locks
            .get(path)
            .and_then(|v| v.upgrade())
            .unwrap_or_default();
        locks.insert(path.into(), std::sync::Arc::downgrade(&lock));
        lock
    };
    let _guard = match lock.try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            let _finished = lock.lock().await;
            return Ok(sqlx::query_scalar("SELECT av_status FROM downloads WHERE id=? AND destination_path=? AND status='completed'").bind(id).bind(path).fetch_one(db).await?);
        }
    };
    let (previous,part,key):(String,String,String)=sqlx::query_as("SELECT av_status,part_path,ledger_key FROM downloads WHERE id=? AND destination_path=? AND status='completed'").bind(id).bind(path).fetch_one(db).await?;
    if previous == "threat" {
        return Ok(previous);
    }
    sqlx::query("UPDATE downloads SET av_status='scanning',av_details='',av_engine='Antivirus' WHERE id=? AND ledger_key=? AND status='completed'").bind(id).bind(&key).execute(db).await?;
    let p_owned = PathBuf::from(path);
    let stamp = tokio::task::spawn_blocking({
        let p = p_owned.clone();
        move || disk::stamp(&p).ok().flatten()
    })
    .await
    .ok()
    .flatten();
    let result: Result<Verdict> = async {
        ensure!(
            stamp.is_some(),
            "The downloaded file is missing or has moved."
        );
        let config = settings(db).await?;
        let scans = tokio::task::spawn_blocking({
            let cfg = config.clone();
            let p = p_owned.clone();
            move || scanners(&cfg, &p)
        })
        .await??;
        let mut result = verdict(
            "unavailable",
            "Antivirus",
            "No supported scanner was found. Configure a local scanner in Settings.",
        );
        for s in scans {
            sqlx::query("UPDATE downloads SET av_engine=? WHERE id=? AND ledger_key=?")
                .bind(&s.name)
                .bind(id)
                .bind(&key)
                .execute(db)
                .await?;
            result = run_cli(&s)
                .await
                .unwrap_or_else(|e| verdict("unavailable", &s.name, e.to_string()));
            if result.status != "unavailable" {
                break;
            }
        }
        if config.vt_enabled {
            sqlx::query("UPDATE downloads SET av_engine='VirusTotal' WHERE id=? AND ledger_key=?")
                .bind(id)
                .bind(&key)
                .execute(db)
                .await?;
            result = combine(
                result,
                vt(&p_owned).await.unwrap_or_else(|_| {
                    verdict(
                        "unavailable",
                        "VirusTotal",
                        "VirusTotal lookup unavailable.",
                    )
                }),
            );
        }
        let after = tokio::task::spawn_blocking({
            let p = p_owned.clone();
            move || disk::stamp(&p)
        })
        .await??;
        ensure!(
            after == stamp || (result.status == "threat" && after.is_none()),
            "File changed during scanning. Scan the current file again."
        );
        Ok(result)
    }
    .await;
    let v = result.unwrap_or_else(|e| verdict("unavailable", "Antivirus", e.to_string()));
    let part_stamp = tokio::task::spawn_blocking({
        let part_path = PathBuf::from(&part);
        let s = stamp.clone();
        move || disk::stamp(&part_path).ok().flatten().filter(|v| Some(v) == s.as_ref())
    })
    .await
    .ok()
    .flatten();
    let rows=sqlx::query("UPDATE downloads SET av_status=?,av_engine=?,av_details=?,av_stamp=?,av_part_stamp=? WHERE id=? AND ledger_key=? AND status='completed'")
        .bind(v.status).bind(v.engine).bind(v.details).bind(stamp).bind(part_stamp).bind(id).bind(key).execute(db).await?.rows_affected();
    ensure!(rows == 1, "Download changed during scanning.");
    Ok(v.status.into())
}
#[tauri::command]
pub async fn scan_downloaded_file(
    window: tauri::WebviewWindow,
    path: String,
) -> Result<String, String> {
    use tauri::Emitter;
    let e = window.state::<Engine>();
    let id = crate::completion::owned_id(&e.db, &path, window.label())
        .await
        .map_err(|e| e.to_string())?;
    let current: String = sqlx::query_scalar("SELECT av_status FROM downloads WHERE id=? AND status='completed'")
        .bind(id)
        .fetch_one(&e.db)
        .await
        .map_err(|e| e.to_string())?;
    if current == "scanning" {
        return Ok("scanning".into());
    }
    let _ = sqlx::query(
        "UPDATE downloads SET av_status='scanning',av_engine='Antivirus' WHERE id=? AND status='completed'",
    )
    .bind(id)
    .execute(&e.db)
    .await;
    let app = window.app_handle().clone();
    if !app.webview_windows().is_empty() {
        let _ = app.emit("dashboard-changed", ());
    }
    let db = e.db.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(err) = scan(&db, id, &path).await {
            eprintln!("Manual antivirus scan failed: {err}");
        }
        if !app.webview_windows().is_empty() {
            let _ = app.emit("dashboard-changed", ());
        }
    });
    Ok("scanning".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interpret_results() {
        assert_eq!(
            classify(
                "Microsoft Defender",
                Some(2),
                "service disabled: 0x800106ba",
                &[]
            )
            .status,
            "unavailable"
        );
        assert_eq!(
            classify("Microsoft Defender", Some(2), "Threat : Test.Sample", &[]).status,
            "threat"
        );
        assert_eq!(
            classify(
                "Microsoft Defender",
                Some(2),
                "File: C:/Threat Samples/test.zip\nThreat: none",
                &[]
            )
            .status,
            "unavailable"
        );
        assert_eq!(
            classify("Kaspersky", Some(101), "Detected: Sample", &[101, 102]).status,
            "threat"
        );
        assert_eq!(
            classify("Kaspersky", Some(102), "", &[101, 102]).status,
            "threat"
        );
        assert_eq!(
            classify("Custom antivirus", Some(5), "", &[1]).status,
            "unavailable"
        );
        assert_eq!(
            combine(
                verdict("clean", "Local", ""),
                verdict("threat", "VirusTotal", "4 / 72 flagged")
            )
            .status,
            "threat"
        );
        assert_eq!(
            combine(
                verdict("unavailable", "Local", ""),
                verdict("clean", "VirusTotal", "0 / 72 flagged")
            )
            .status,
            "unavailable"
        );
    }
}
