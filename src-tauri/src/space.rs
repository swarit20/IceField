use anyhow::{anyhow, ensure, Context, Result};
use std::{
    io,
    path::{Path, PathBuf},
};
use tauri::{Emitter, Manager};

fn existing_folder(folder: &Path) -> Result<PathBuf> {
    ensure!(folder.is_absolute(), "Choose an absolute save folder.");
    for parent in folder.ancestors() {
        match std::fs::metadata(parent) {
            Ok(meta) if meta.is_dir() => return Ok(std::fs::canonicalize(parent)?),
            Ok(_) => anyhow::bail!("The save location must be a folder."),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).context("Cannot access the save folder"),
        }
    }
    anyhow::bail!("Cannot find the drive for the save folder.")
}

/// Walks `folder.ancestors()` to find the deepest existing directory or drive root
/// and returns available bytes via `available()` (`GetDiskFreeSpaceExW` on Windows).
pub fn available_for_save_dir(folder: &Path) -> io::Result<u64> {
    if !folder.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose an absolute save folder.",
        ));
    }
    for ancestor in folder.ancestors() {
        match std::fs::metadata(ancestor) {
            Ok(meta) if meta.is_dir() => return available(ancestor),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "The save location must be a folder.",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "Cannot find the drive for the save folder.",
    ))
}

/// Formats free disk bytes using binary `1024` units matching Windows File Explorer.
pub fn format_free_space_binary(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    const GIB: u64 = 1024 * MIB;
    const TIB: u64 = 1024 * GIB;
    if bytes >= TIB {
        format!("{:.2} TB free", bytes as f64 / TIB as f64)
    } else if bytes >= GIB {
        format!("{:.2} GB free", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MB free", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KB free", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B free")
    }
}

/// Returns the persisted default save folder if valid and absolute, otherwise `<Downloads>/SignalField`.
pub async fn configured_save_dir(app: &tauri::AppHandle, db: &sqlx::SqlitePool) -> PathBuf {
    if let Ok(Some(saved)) =
        sqlx::query_scalar::<_, String>("SELECT value FROM app_preferences WHERE key='default_save_dir'")
            .fetch_optional(db)
            .await
    {
        let trimmed = saved.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_absolute() {
                return path;
            }
        }
    }
    if let Ok(dir) = app.path().download_dir() {
        return dir.join("SignalField");
    }
    if let Ok(home) = app.path().home_dir() {
        return home.join("Downloads").join("SignalField");
    }
    std::env::temp_dir().join("SignalField")
}

/// Persists `default_save_dir` when `folder` is absolute and notifies open windows.
pub async fn set_configured_save_dir(
    app: &tauri::AppHandle,
    db: &sqlx::SqlitePool,
    folder: &Path,
) {
    if !folder.is_absolute() {
        return;
    }
    let clean = crate::completion::shell_path(folder)
        .ok()
        .or_else(|| folder.to_str().map(str::to_owned));
    let Some(raw) = clean.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    if sqlx::query(
        "INSERT INTO app_preferences(key, value) VALUES('default_save_dir', ?)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
    )
    .bind(raw)
    .execute(db)
    .await
    .is_ok()
        && !app.webview_windows().is_empty()
    {
        let _ = app.emit("dashboard-changed", ());
    }
}

#[tauri::command]
pub async fn set_default_save_folder(
    app: tauri::AppHandle,
    e: tauri::State<'_, crate::engine::Engine>,
    folder: String,
) -> Result<(), String> {
    let trimmed = folder.trim();
    if trimmed.is_empty() {
        return Err("Choose an absolute save folder.".into());
    }
    let path = PathBuf::from(trimmed);
    let check_path = path.clone();
    tokio::task::spawn_blocking(move || existing_folder(&check_path))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| format!("{err:#}"))?;
    set_configured_save_dir(&app, &e.db, &path).await;
    Ok(())
}

#[cfg(windows)]
pub fn available(folder: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            path: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let path: Vec<_> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut bytes = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(bytes)
    }
}

#[cfg(unix)]
pub fn available(folder: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(folder.as_os_str().as_bytes())?;
    let mut info = std::mem::MaybeUninit::uninit();
    if unsafe { libc::statvfs(name.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    Ok((info.f_bavail as u64).saturating_mul(info.f_frsize as u64))
}

#[cfg(windows)]
fn volume_key(folder: &Path) -> io::Result<String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetVolumePathNameW(path: *const u16, root: *mut u16, size: u32) -> i32;
    }
    let path: Vec<_> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut root = vec![0u16; 32768];
    if unsafe { GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let end = root.iter().position(|v| *v == 0).unwrap_or(root.len());
    Ok(String::from_utf16_lossy(&root[..end]).to_lowercase())
}

#[cfg(unix)]
fn volume_key(folder: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(folder)?.dev().to_string())
}

fn size(bytes: u64) -> String {
    for (factor, unit) in [
        (1_000_000_000_000, "TB"),
        (1_000_000_000, "GB"),
        (1_000_000, "MB"),
        (1_000, "KB"),
    ] {
        if bytes >= factor {
            let value = format!("{:.2}", bytes as f64 / factor as f64);
            return format!(
                "{} {unit}",
                value.trim_end_matches('0').trim_end_matches('.')
            );
        }
    }
    format!("{bytes} B")
}

fn check_bytes(needed: u64, free: u64) -> Result<()> {
    if needed > free {
        anyhow::bail!(
            "Not enough disk space. {} needed, {} available. Free {} and try again.",
            size(needed),
            size(free),
            size(needed - free)
        );
    }
    Ok(())
}

pub async fn check(folder: &Path, needed: Option<u64>) -> Result<()> {
    let Some(needed) = needed.filter(|bytes| *bytes > 0) else {
        return Ok(());
    };
    let folder = folder.to_owned();
    tokio::task::spawn_blocking(move || {
        let path = existing_folder(&folder)?;
        let free = available(&path).context("Could not check free space in the save folder")?;
        check_bytes(needed, free)
    })
    .await?
}

pub async fn check_batch(folders: Vec<(PathBuf, u64)>) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        let mut volumes = std::collections::HashMap::new();
        for (folder, bytes) in folders.into_iter().filter(|(_, bytes)| *bytes > 0) {
            let path = existing_folder(&folder)?;
            let key = volume_key(&path).context("Could not identify the destination drive")?;
            let entry = volumes.entry(key).or_insert((path, 0u64));
            entry.1 = entry
                .1
                .checked_add(bytes)
                .ok_or_else(|| anyhow!("Batch size is too large."))?;
        }
        for (_, (path, bytes)) in volumes {
            let free = available(&path).context("Could not check free space in the save folder")?;
            check_bytes(bytes, free)?;
        }
        Ok(())
    })
    .await?
}

#[tauri::command]
pub async fn disk_space_warning(folder: PathBuf, bytes: Option<u64>) -> Option<String> {
    check(&folder, bytes).await.err().map(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_required_available_and_shortfall_in_decimal_units() {
        assert_eq!(
            check_bytes(3_250_000_000, 2_000_000_000)
                .unwrap_err()
                .to_string(),
            "Not enough disk space. 3.25 GB needed, 2 GB available. Free 1.25 GB and try again."
        );
        assert!(check_bytes(21, 21).is_ok());
        assert!(check_bytes(0, 0).is_ok());
        assert!(check_bytes(5001, 5000)
            .unwrap_err()
            .to_string()
            .contains("Free 1 B"));
    }

    #[test]
    fn prospective_subfolders_share_one_volume_budget() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let root = std::env::temp_dir();
                let folder = root.join(format!("swiftfetch-space-test-{}", std::process::id()));
                let bytes = available(&root).unwrap() / 4 * 3;
                assert!(check(&folder, Some(bytes)).await.is_ok());
                let error = check_batch(vec![(folder.join("a"), bytes), (folder.join("b"), bytes)])
                    .await
                    .unwrap_err();
                assert!(
                    error.to_string().contains("Not enough disk space"),
                    "{error}"
                );
                assert!(!folder.exists());
            });
    }

    #[test]
    fn formats_binary_free_space_matching_windows_explorer() {
        assert_eq!(format_free_space_binary(238_843_109_376), "222.44 GB free");
        assert_eq!(format_free_space_binary(222_440_000_000), "207.16 GB free");
        assert_eq!(format_free_space_binary(1_649_267_441_664), "1.50 TB free");
        assert_eq!(format_free_space_binary(52_428_800), "50.0 MB free");
        assert_eq!(format_free_space_binary(1_536), "1.5 KB free");
        assert_eq!(format_free_space_binary(512), "512 B free");
    }

    #[test]
    fn available_for_save_dir_walks_nonexistent_nested_subfolders() {
        let nested = std::env::temp_dir()
            .join(format!("swiftfetch-nonexistent-{}", std::process::id()))
            .join("nested")
            .join("deep");
        assert!(!nested.exists());
        let free = available_for_save_dir(&nested).unwrap();
        assert!(free > 0);
        assert!(!nested.exists());
    }
}
