use anyhow::{anyhow, ensure, Context, Result};
use std::{
    io,
    path::{Path, PathBuf},
};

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
}
