use super::Session;
use anyhow::Result;
use sqlx::SqlitePool;

// SQLite stores a random reference. Authentication material belongs in the OS credential store.
pub async fn save(db: &SqlitePool, s: &Session) -> Result<Option<String>> {
    if s.cookie.is_none() && s.agent.is_none() && s.referer.is_none() {
        return Ok(None);
    }
    let key: String = sqlx::query_scalar("SELECT lower(hex(randomblob(16)))")
        .fetch_one(db)
        .await?;
    let values = [s.cookie.as_ref(), s.referer.as_ref(), s.agent.as_ref()]
        .map(|v| v.map(|h| h.as_bytes().to_vec()));
    let data = serde_json::to_string(&values)?;
    let id = key.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        keyring::Entry::new("SignalField refreshed download", &id)?.set_password(&data)?;
        Ok(())
    })
    .await??;
    Ok(Some(key))
}
pub async fn load(db: &SqlitePool, id: i64) -> Result<Session> {
    let key: Option<String> =
        sqlx::query_scalar("SELECT credential FROM refreshed_sources WHERE download_id=?")
            .bind(id)
            .fetch_optional(db)
            .await?
            .flatten();
    let Some(key) = key else {
        return Ok(Session::default());
    };
    tokio::task::spawn_blocking(move || -> Result<Session> {
        let data = keyring::Entry::new("SignalField refreshed download", &key)?.get_password()?;
        let [cookie, referer, agent]: [Option<Vec<u8>>; 3] = serde_json::from_str(&data)?;
        let header = |b: Option<Vec<u8>>| b.map(reqwest::header::HeaderValue::try_from).transpose();
        Ok(Session {
            cookie: header(cookie)?,
            referer: header(referer)?,
            agent: header(agent)?,
        })
    })
    .await?
}
pub async fn forget(key: Option<String>) {
    if let Some(key) = key {
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(entry) = keyring::Entry::new("SignalField refreshed download", &key) {
                let _ = entry.delete_credential();
            }
        })
        .await;
    }
}
