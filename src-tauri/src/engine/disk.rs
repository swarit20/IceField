use anyhow::{ensure, Result};
use std::{fs::File, io, path::Path};

#[cfg(windows)]
fn allocated_bytes(file: &File) -> io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct FileStandardInfo {
        allocation_size: i64,
        end_of_file: i64,
        number_of_links: u32,
        delete_pending: u8,
        directory: u8,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(
            file: std::os::windows::io::RawHandle,
            class: i32,
            info: *mut FileStandardInfo,
            size: u32,
        ) -> i32;
    }
    const FILE_STANDARD_INFO: i32 = 1;
    let mut info = std::mem::MaybeUninit::<FileStandardInfo>::uninit();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_STANDARD_INFO,
            info.as_mut_ptr(),
            std::mem::size_of::<FileStandardInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { info.assume_init() }.allocation_size.max(0) as u64)
}

#[cfg(unix)]
fn allocated_bytes(file: &File) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.blocks().saturating_mul(512))
}

pub(super) fn additional_bytes(length: u64, written: u64, file: &File) -> u64 {
    // Preallocation has already reduced the drive's reported free space.
    let reserved = allocated_bytes(file).unwrap_or(0).saturating_sub(written);
    length.saturating_sub(written).saturating_sub(reserved)
}

pub(crate) async fn additional_bytes_at(
    length: u64,
    written: u64,
    path: std::path::PathBuf,
) -> u64 {
    tokio::task::spawn_blocking(move || {
        File::open(path).map_or_else(|_| length, |file| additional_bytes(length, written, &file))
    })
    .await
    .unwrap_or(length)
}

pub fn write_at(file: &File, offset: i64, data: &[u8]) -> io::Result<()> {
    let mut written = 0;
    while written < data.len() {
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_write(
            file,
            &data[written..],
            offset as u64 + written as u64,
        )?;
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::write_at(
            file,
            &data[written..],
            offset as u64 + written as u64,
        )?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        written += n;
    }
    Ok(())
}
pub fn stamp(path: &Path) -> Result<Option<String>> {
    let m = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        m.file_type().is_file(),
        "The destination is a directory or link. Choose a different filename."
    );
    let modified = m
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        format!("{}-{}", m.dev(), m.ino())
    };
    #[cfg(windows)]
    let identity = {
        use std::os::windows::fs::MetadataExt;
        m.creation_time().to_string()
    };
    Ok(Some(format!("{identity}-{}-{modified}", m.len())))
}
pub fn publish(part: &Path, target: &Path, approved: Option<&str>) -> Result<()> {
    ensure!(
        stamp(target)?.as_deref() == approved,
        "Destination changed before completion. The downloaded partial file has been preserved."
    );
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(old: *const u16, new: *const u16, flags: u32) -> i32;
        }
        let a: Vec<_> = part.as_os_str().encode_wide().chain(Some(0)).collect();
        let b: Vec<_> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        if unsafe {
            MoveFileExW(
                a.as_ptr(),
                b.as_ptr(),
                if approved.is_some() { 9 } else { 8 },
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    #[cfg(unix)]
    {
        if approved.is_some() {
            std::fs::rename(part, target)?;
            std::fs::File::open(target.parent().unwrap())?.sync_all()?;
            return Ok(());
        }
        // A same-directory link is atomic and never replaces another file.
        std::fs::hard_link(part, target)?;
        std::fs::File::open(target.parent().unwrap())?.sync_all()?;
        std::fs::remove_file(part)?;
        std::fs::File::open(target.parent().unwrap())?.sync_all()?;
    }
    Ok(())
}
