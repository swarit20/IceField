use flate2::read::DeflateDecoder;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

const SIG_EOCD: u32 = 0x0605_4b50;
const SIG_CDH: u32 = 0x0201_4b50;
const SIG_LFH: u32 = 0x0403_4b50;

#[derive(Debug)]
struct ZipEntry {
    name: String,
    method: u16,
    crc32: u32,
    comp_size: usize,
    uncomp_size: usize,
    local_header_offset: usize,
    is_dir: bool,
}

#[inline]
fn u16_le(data: &[u8], off: usize) -> Result<u16, String> {
    let slice = data
        .get(off..off + 2)
        .ok_or_else(|| "Unexpected end of ZIP archive".to_string())?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn u32_le(data: &[u8], off: usize) -> Result<u32, String> {
    let slice = data
        .get(off..off + 4)
        .ok_or_else(|| "Unexpected end of ZIP archive".to_string())?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn find_eocd(data: &[u8]) -> Result<usize, String> {
    if data.len() < 22 {
        return Err("Corrupted setup archive: too small".into());
    }
    let min_off = data.len().saturating_sub(65_557);
    let mut i = data.len() - 22;
    loop {
        if u32_le(data, i)? == SIG_EOCD {
            return Ok(i);
        }
        if i <= min_off {
            break;
        }
        i -= 1;
    }
    Err("Corrupted setup archive: central directory missing".into())
}

fn sanitize_relative_path(raw: &str) -> Result<PathBuf, String> {
    let normalized = raw.replace('\\', "/");
    let mut out = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if !s.is_empty() {
                    out.push(seg);
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Blocked unsafe archive path: {raw}"));
            }
        }
    }
    Ok(out)
}

fn parse_entries(data: &[u8]) -> Result<(Vec<ZipEntry>, u64), String> {
    let eocd = find_eocd(data)?;
    let entry_count = u16_le(data, eocd + 10)? as usize;
    let cd_offset = u32_le(data, eocd + 16)? as usize;
    let mut entries = Vec::with_capacity(entry_count);
    let mut total_bytes: u64 = 0;

    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if u32_le(data, pos)? != SIG_CDH {
            return Err("Corrupted ZIP central directory entry".into());
        }
        let flags = u16_le(data, pos + 8)?;
        if flags & 0x01 != 0 {
            return Err("Encrypted setup payloads are not supported".into());
        }
        let method = u16_le(data, pos + 10)?;
        let crc32 = u32_le(data, pos + 16)?;
        let comp_size = u32_le(data, pos + 20)? as usize;
        let uncomp_size = u32_le(data, pos + 24)? as usize;
        let name_len = u16_le(data, pos + 28)? as usize;
        let extra_len = u16_le(data, pos + 30)? as usize;
        let comment_len = u16_le(data, pos + 32)? as usize;
        let local_header_offset = u32_le(data, pos + 42)? as usize;

        let name_slice = data
            .get(pos + 46..pos + 46 + name_len)
            .ok_or_else(|| "Truncated ZIP filename".to_string())?;
        let name = String::from_utf8_lossy(name_slice).into_owned();
        let is_dir = name.ends_with('/') || name.ends_with('\\');
        if !is_dir {
            total_bytes = total_bytes.saturating_add(uncomp_size as u64);
        }

        entries.push(ZipEntry {
            name,
            method,
            crc32,
            comp_size,
            uncomp_size,
            local_header_offset,
            is_dir,
        });
        pos += 46 + name_len + extra_len + comment_len;
    }
    Ok((entries, total_bytes))
}

/// Extracts `payload.zip` into `dest_dir` with byte-level progress reporting.
/// Returns the total uncompressed bytes written and relative file list for clean uninstall tracking.
pub fn extract_payload<F>(
    archive: &[u8],
    dest_dir: &Path,
    mut on_progress: F,
) -> Result<(u64, Vec<String>), String>
where
    F: FnMut(u64, u64),
{
    let (entries, total_bytes) = parse_entries(archive)?;
    if entries.is_empty() || total_bytes == 0 {
        return Err(
            "Installer payload is empty. Rebuild SignalField Setup before running installation."
                .into(),
        );
    }

    fs::create_dir_all(dest_dir).map_err(|e| {
        if e.raw_os_error() == Some(5) {
            format!(
                "Access denied creating {}. Choose a user folder such as %LOCALAPPDATA%\\SignalField, or run SignalField Setup as Administrator.",
                dest_dir.display()
            )
        } else {
            format!("Could not create folder {}: {e}", dest_dir.display())
        }
    })?;

    let mut written_total: u64 = 0;
    let mut installed_files = Vec::with_capacity(entries.len());
    let mut buf = vec![0u8; 64 * 1024];

    for entry in &entries {
        let rel = sanitize_relative_path(&entry.name)?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dest_dir.join(&rel);
        if entry.is_dir {
            fs::create_dir_all(&target)
                .map_err(|e| format!("Failed creating folder {}: {e}", target.display()))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating folder {}: {e}", parent.display()))?;
        }

        let lfh = entry.local_header_offset;
        if u32_le(archive, lfh)? != SIG_LFH {
            return Err(format!("Corrupted ZIP local header for {}", entry.name));
        }
        let lfh_name_len = u16_le(archive, lfh + 26)? as usize;
        let lfh_extra_len = u16_le(archive, lfh + 28)? as usize;
        let data_start = lfh + 30 + lfh_name_len + lfh_extra_len;
        let data_end = data_start
            .checked_add(entry.comp_size)
            .ok_or_else(|| "ZIP entry overflow".to_string())?;
        let compressed = archive
            .get(data_start..data_end)
            .ok_or_else(|| format!("Truncated payload data for {}", entry.name))?;

        let mut file = match File::create(&target) {
            Ok(f) => f,
            Err(e) if e.raw_os_error() == Some(32) => {
                // Windows allows renaming an in-use executable so the replacement can be written cleanly.
                let old_path = target.with_extension("old");
                let _ = fs::remove_file(&old_path);
                let _ = fs::rename(&target, &old_path);
                File::create(&target).map_err(|e2| {
                    format!(
                        "Cannot write {} ({e2}). Close SignalField and any open browsers, then retry.",
                        target.display()
                    )
                })?
            }
            Err(e) if e.raw_os_error() == Some(5) => {
                return Err(format!(
                    "Access denied writing {}. Choose a user folder such as %LOCALAPPDATA%\\SignalField, or run SignalField Setup as Administrator.",
                    target.display()
                ));
            }
            Err(e) => {
                return Err(format!(
                    "Cannot write {} ({e}). Close SignalField if it is running and retry.",
                    target.display()
                ));
            }
        };
        let mut hasher = crc32fast::Hasher::new();

        match entry.method {
            0 => {
                if compressed.len() != entry.uncomp_size {
                    return Err(format!("Corrupted size for {}", entry.name));
                }
                for chunk in compressed.chunks(64 * 1024) {
                    file.write_all(chunk)
                        .map_err(|e| format!("Write failed for {}: {e}", target.display()))?;
                    hasher.update(chunk);
                    written_total = written_total.saturating_add(chunk.len() as u64);
                    on_progress(written_total, total_bytes);
                }
            }
            8 => {
                let mut decoder = DeflateDecoder::new(compressed);
                let mut entry_written: usize = 0;
                loop {
                    let n = decoder
                        .read(&mut buf)
                        .map_err(|e| format!("Decompression error on {}: {e}", entry.name))?;
                    if n == 0 {
                        break;
                    }
                    file.write_all(&buf[..n])
                        .map_err(|e| format!("Write failed for {}: {e}", target.display()))?;
                    hasher.update(&buf[..n]);
                    entry_written += n;
                    written_total = written_total.saturating_add(n as u64);
                    on_progress(written_total, total_bytes);
                }
                if entry_written != entry.uncomp_size {
                    return Err(format!("Size mismatch extracting {}", entry.name));
                }
            }
            other => {
                return Err(format!(
                    "Unsupported ZIP compression method {other} for {}",
                    entry.name
                ));
            }
        }

        if hasher.finalize() != entry.crc32 {
            return Err(format!("Checksum verification failed for {}", entry.name));
        }

        installed_files.push(rel.to_string_lossy().replace('/', "\\"));
    }

    Ok((total_bytes, installed_files))
}
