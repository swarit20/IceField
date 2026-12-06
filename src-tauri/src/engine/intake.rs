use super::{
    disk,
    http::{Probe, Session},
    valid_name, Engine,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub struct Collision {
    pub target: String,
    pub target_id: Option<i64>,
    pub stamp: Option<String>,
    pub orphan_stamp: Option<String>,
    pub resume_id: Option<i64>,
    pub resume_path: Option<String>,
    pub existing: String,
    pub can_overwrite: bool,
    pub numbered: String,
}
#[derive(Serialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    Duplicate { collision: Collision },
    Accepted { id: i64, started: bool },
}
#[derive(Deserialize, Clone)]
pub struct Request {
    pub url: String,
    pub name: String,
    pub folder: PathBuf,
    pub category: String,
    pub connections: i64,
    pub queued: bool,
    pub size: Option<i64>,
    pub budget: Option<i64>,
    pub sha256: Option<String>,
}
#[derive(Clone, sqlx::FromRow)]
struct Existing {
    id: i64,
    source_url: String,
    destination_path: String,
    part_path: String,
    status: String,
    total_bytes: Option<i64>,
    accepts_ranges: bool,
    etag: Option<String>,
    last_modified: Option<String>,
    connection_mode: Option<String>,
    expected_hash: String,
}
fn same(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}
fn entry(p: &Path) -> Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn resumable(old: &Existing, p: &Probe, url: &str, sha256: Option<&str>) -> bool {
    if matches!(old.status.as_str(), "completed" | "deleted_threat")
        || !old.accepts_ranges
        || !p.ranges
        || old.total_bytes != p.length
    {
        return false;
    }
    if !entry(Path::new(&old.part_path))
        .ok()
        .flatten()
        .is_some_and(|m| m.is_file() && Some(m.len() as i64) == p.length)
    {
        return false;
    }
    if old.source_url != url {
        let (Ok(original), Ok(incoming)) = (
            super::http::parse_url(&old.source_url),
            super::http::parse_url(url),
        ) else {
            return false;
        };
        if original.origin() != incoming.origin() || original.path() != incoming.path() {
            return false;
        }
    }
    if let Some(hash) = sha256.filter(|s| !s.trim().is_empty()) {
        if !hash.trim().eq_ignore_ascii_case(&old.expected_hash) {
            return false;
        }
    }
    if old.connection_mode.as_deref() == Some("sha256") && old.expected_hash.len() == 64 {
        return p
            .repr_sha256
            .as_deref()
            .is_none_or(|digest| digest.eq_ignore_ascii_case(&old.expected_hash));
    }
    match old.etag.as_deref().filter(|v| !v.starts_with("W/")) {
        Some(tag) => Some(tag) == p.etag.as_deref(),
        None => old.last_modified.is_some() && old.last_modified == p.modified,
    }
}
fn numbered(name: &str, n: u32) -> String {
    let file = Path::new(name);
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let ext = file
        .extension()
        .map(|v| format!(".{}", v.to_string_lossy()))
        .unwrap_or_default();
    let suffix = format!(" ({n}){ext}");
    let mut stem = stem.as_ref();
    while stem.len() + suffix.len() > 180 && !stem.is_empty() {
        stem = &stem[..stem.char_indices().last().unwrap().0]
    }
    format!("{stem}{suffix}")
}
async fn identify(e: &Engine, r: &Request, p: &Probe, folder: &Path) -> Result<Option<Collision>> {
    let dest = folder.join(&r.name);
    let part = folder.join(format!("{}.part", r.name));
    let files:Vec<Existing>=sqlx::query_as("SELECT id,source_url,destination_path,part_path,status,total_bytes,accepts_ranges,etag,last_modified,connection_mode,expected_hash FROM downloads ORDER BY id DESC").fetch_all(&e.db).await?;
    let target = files
        .iter()
        .find(|j| same(Path::new(&j.destination_path), &dest));
    let protected = files.iter().any(|j| {
        same(Path::new(&j.part_path), &dest)
            || same(Path::new(&j.destination_path), &part)
            || same(Path::new(&j.part_path), &part) && !same(Path::new(&j.destination_path), &dest)
    });
    let matches: Vec<_> = files
        .iter()
        .filter(|j| {
            j.source_url == r.url
                || Path::new(&j.destination_path)
                    .file_name()
                    .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(&r.name))
        })
        .collect();
    let disk = entry(&dest)?;
    let partial = entry(&part)?;
    if target.is_none() && matches.is_empty() && !protected && disk.is_none() && partial.is_none() {
        return Ok(None);
    }
    let regular = disk.as_ref().is_some_and(|m| m.is_file());
    let stamp = if regular { disk::stamp(&dest)? } else { None };
    let unmanaged_partial = !files.iter().any(|j| same(Path::new(&j.part_path), &part));
    let orphan_stamp = if unmanaged_partial && partial.as_ref().is_some_and(|m| m.is_file()) {
        disk::stamp(&part)?
    } else {
        None
    };
    let candidate = target
        .into_iter()
        .chain(matches.iter().copied())
        .find(|j| resumable(j, p, &r.url, r.sha256.as_deref()));
    let existing = target
        .or_else(|| matches.first().copied())
        .map(|j| j.destination_path.clone())
        .unwrap_or_else(|| {
            if disk.is_some() {
                dest.clone()
            } else {
                part.clone()
            }
            .display()
            .to_string()
        });
    let mut n = 1;
    let next = loop {
        let next = numbered(&r.name, n);
        let path = folder.join(&next);
        let partial = folder.join(format!("{next}.part"));
        let taken = files.iter().any(|j| {
            [Path::new(&j.destination_path), Path::new(&j.part_path)]
                .iter()
                .any(|p| same(p, &path) || same(p, &partial))
        });
        if !taken && entry(&path)?.is_none() && entry(&partial)?.is_none() {
            break next;
        }
        n += 1;
        ensure!(n < 100_000, "No numbered filename is available");
    };
    Ok(Some(Collision {
        target: dest.display().to_string(),
        target_id: target.map(|j| j.id),
        resume_id: candidate.map(|j| j.id),
        resume_path: candidate.map(|j| j.destination_path.clone()),
        existing,
        numbered: next,
        can_overwrite: !protected
            && disk.as_ref().is_none_or(|m| m.is_file())
            && partial.as_ref().is_none_or(|m| m.is_file())
            && (target.is_some() || regular || orphan_stamp.is_some()),
        stamp,
        orphan_stamp,
    }))
}

pub async fn submit(
    e: &Engine,
    r: &Request,
    p: &Probe,
    session: Session,
    choice: &str,
    review: Option<&Collision>,
) -> Result<Outcome> {
    ensure!(
        valid_name(&r.name) && r.folder.is_absolute() && r.budget.is_none_or(|v| v >= 0),
        "Choose a valid filename and absolute save folder"
    );
    ensure!(
        [4, 8, 16, 32, -8, -16, -32].contains(&r.connections)
            && [
                "Auto",
                "Videos",
                "Archives",
                "Software",
                "Documents",
                "Audio"
            ]
            .contains(&r.category.as_str()),
        "Invalid transfer settings"
    );
    ensure!(
        r.size == p.length,
        "Remote size changed. Inspect the link again."
    );
    ensure!(
        ["check", "resume", "number", "overwrite"].contains(&choice),
        "Unknown duplicate choice"
    );
    let _guard = e.control.lock().await;
    tokio::fs::create_dir_all(&r.folder).await?;
    let folder = tokio::fs::canonicalize(&r.folder).await?;
    let conflict = identify(e, r, p, &folder).await?;
    let mut name = r.name.clone();
    let mut replace = None;
    if let Some(conflict) = conflict.as_ref() {
        if choice == "check" || review != Some(conflict) {
            return Ok(Outcome::Duplicate {
                collision: conflict.clone(),
            });
        }
        match choice {
            "resume" => {
                let id = conflict
                    .resume_id
                    .context("No compatible partial transfer")?;
                let (url, status): (String, String) =
                    sqlx::query_as("SELECT source_url,status FROM downloads WHERE id=?")
                        .bind(id)
                        .fetch_one(&e.db)
                        .await?;
                if url != r.url && status != "active" {
                    e.refresh(id, &r.url, session).await?
                } else if url == r.url
                    && (session.cookie.is_some()
                        || session.referer.is_some()
                        || session.agent.is_some())
                {
                    e.sessions.lock().await.insert(id, session);
                }
                e.start(id).await?;
                return Ok(Outcome::Accepted { id, started: true });
            }
            "number" => name = conflict.numbered.clone(),
            "overwrite" => {
                ensure!(
                    conflict.can_overwrite,
                    "Select a numbered copy for this destination"
                );
                if let Some(id) = conflict.target_id {
                    crate::space::check(&folder, p.length.map(|size| size as u64)).await?;
                    e.pause(id).await;
                    let latest = identify(e, r, p, &folder)
                        .await?
                        .context("Destination changed. Review it again.")?;
                    if latest != *conflict {
                        return Ok(Outcome::Duplicate { collision: latest });
                    }
                }
                replace = Some(conflict);
            }
            _ => unreachable!(),
        }
    } else if choice != "check" {
        bail!("The previous duplicate is gone. Review the destination again.")
    }
    let id = e
        .create_prepared(
            &r.url,
            &folder,
            &name,
            r.connections,
            r.budget,
            session,
            p,
            r.sha256.as_deref(),
            (r.category != "Auto").then_some(r.category.as_str()),
            replace,
        )
        .await?;
    if !r.queued {
        if let Err(error) = e.start(id).await {
            sqlx::query("UPDATE downloads SET status='failed',error=? WHERE id=?")
                .bind(error.to_string())
                .bind(id)
                .execute(&e.db)
                .await?;
            return Ok(Outcome::Accepted { id, started: false });
        }
    }
    Ok(Outcome::Accepted {
        id,
        started: !r.queued,
    })
}
