use super::{
    http::{Probe, Session},
    Engine,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use tauri::State;
#[derive(Deserialize, Default)]
pub struct Headers {
    cookie: Option<String>,
    referer: Option<String>,
    user_agent: Option<String>,
}
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RefreshCheckResult {
    Resumed,
    Incompatible {
        reason: String,
        old_size: Option<i64>,
        new_size: Option<i64>,
        supports_range: bool,
    },
}

impl Engine {
    pub(crate) async fn restart_link(
        &self,
        id: i64,
        direct: &str,
        original: &str,
        p: &Probe,
        session: Session,
    ) -> Result<()> {
        let old:String=sqlx::query_scalar("SELECT part_path FROM downloads WHERE id=? AND status NOT IN ('completed','deleted_threat')").bind(id).fetch_one(&self.db).await?;
        let nonce: String = sqlx::query_scalar("SELECT lower(hex(randomblob(12)))")
            .fetch_one(&self.db)
            .await?;
        let path = std::path::Path::new(&old).with_extension(format!("{nonce}.part"));
        crate::space::check(
            path.parent().context("Missing save folder")?,
            p.length.map(|n| n as u64),
        )
        .await?;
        let old_key: Option<String> =
            sqlx::query_scalar("SELECT credential FROM refreshed_sources WHERE download_id=?")
                .bind(id)
                .fetch_optional(&self.db)
                .await?
                .flatten();
        let credential = super::session_store::save(&self.db, &session).await?;
        let file = match tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .await
        {
            Ok(f) => f,
            Err(err) => {
                super::session_store::forget(credential).await;
                return Err(err.into());
            }
        };
        let result:Result<()>=async {
            file.set_len(p.length.unwrap_or(0) as u64).await?;
            file.sync_all().await?;
            let mut tx=self.db.begin().await?;
            let pinned:String=sqlx::query_scalar("SELECT expected_hash FROM downloads WHERE id=?").bind(id).fetch_one(&mut *tx).await?;
            let mode=if p.ranges && pinned.len()==64 {"sha256"} else if p.ranges && p.validator().is_some() {"verified"} else {"single"};
            sqlx::query("DELETE FROM chunks WHERE download_id=?").bind(id).execute(&mut *tx).await?;
            sqlx::query("UPDATE downloads SET part_path=?,source_url=?,total_bytes=?,etag=?,last_modified=?,accepts_ranges=?,open_ended=?,connection_mode=?,status='paused',error=NULL WHERE id=?")
                .bind(path.to_str().context("Invalid save path")?).bind(direct).bind(p.length).bind(&p.etag).bind(&p.modified).bind(mode!="single").bind(p.open_ended).bind(mode).bind(id).execute(&mut *tx).await?;
            if p.length!=Some(0){sqlx::query("INSERT INTO chunks(download_id,start_byte,next_byte,end_byte) VALUES (?,0,0,?)").bind(id).bind(p.length.unwrap_or(i64::MAX)).execute(&mut *tx).await?;}
            sqlx::query("INSERT OR REPLACE INTO refreshed_sources VALUES (?,?,?)").bind(id).bind(original).bind(&credential).execute(&mut *tx).await?;
            sqlx::query("UPDATE package_parts SET url=?,size=?,error=NULL WHERE download_id=?").bind(original).bind(p.length).bind(id).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(())
        }.await;
        drop(file);
        if let Err(err) = result {
            super::session_store::forget(credential).await;
            let _ = tokio::fs::remove_file(path).await;
            return Err(err);
        }
        super::session_store::forget(old_key).await;
        self.sessions.lock().await.insert(id, session);
        let _ = tokio::fs::remove_file(old).await;
        Ok(())
    }
}
#[tauri::command]
pub async fn refresh_download_url(
    e: State<'_, Engine>,
    download_id: i64,
    new_url: String,
    headers: Option<Headers>,
    force_restart: bool,
) -> Result<RefreshCheckResult, String> {
    refresh_link(&e, download_id, &new_url, headers, force_restart)
        .await
        .map_err(|e| format!("{e:#}"))
}
pub(super) async fn refresh_link(
    e: &Engine,
    id: i64,
    url: &str,
    headers: Option<Headers>,
    restart: bool,
) -> Result<RefreshCheckResult> {
    let original: (String, String) =
        sqlx::query_as("SELECT source_url,part_path FROM downloads WHERE id=?")
            .bind(id)
            .fetch_one(&e.db)
            .await?;
    let (direct, p, session) = if crate::resolvers::is_landing_link(url) {
        ensure!(
            headers.is_none(),
            "Provide session headers only for a direct file URL"
        );
        crate::resolvers::resolve(e, url).await?
    } else {
        let h = headers.unwrap_or_default();
        let session = Session {
            cookie: h.cookie.map(|s| s.parse()).transpose()?,
            referer: h.referer.map(|s| s.parse()).transpose()?,
            agent: h.user_agent.map(|s| s.parse()).transpose()?,
        };
        (
            super::http::parse_url(url)?,
            e.probe(url, &session).await?,
            session,
        )
    };
    ensure!(
        !crate::resolvers::is_html(p.mime.as_deref()),
        crate::resolvers::LANDING_PAGE
    );
    let _control = e.control.lock().await;
    let (source,part,old_size):(String,String,Option<i64>)=sqlx::query_as("SELECT source_url,part_path,total_bytes FROM downloads WHERE id=? AND status NOT IN (\'completed\',\'deleted_threat\')").bind(id).fetch_one(&e.db).await?;
    ensure!(
        (source, part) == original,
        "Another refresh changed this download. Please retry."
    );
    e.pause(id).await;
    if restart {
        e.restart_link(id, direct.as_str(), url, &p, session)
            .await?;
    } else {
        if let Err(err) = e
            .refresh_prepared_source(id, direct.as_str(), url, session, p.clone())
            .await
        {
            let reason = err.to_string();
            if [
                "File length changed",
                "File checksum changed",
                "Remote file changed",
                "New URL cannot",
            ]
            .iter()
            .any(|prefix| reason.starts_with(prefix))
            {
                return Ok(RefreshCheckResult::Incompatible {
                    reason,
                    old_size,
                    new_size: p.length,
                    supports_range: p.ranges,
                });
            }
            return Err(err);
        }
    }
    let package: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM package_parts WHERE download_id=?)")
            .bind(id)
            .fetch_one(&e.db)
            .await?;
    if package {
        e.package_ready.notify_one();
    } else {
        e.start(id).await?;
    }
    Ok(RefreshCheckResult::Resumed)
}
