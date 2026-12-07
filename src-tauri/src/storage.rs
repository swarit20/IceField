use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
    SqlitePool,
};
use std::{path::Path, time::Duration};

/// Opens the SQLite pool with WAL configuration and runs embedded migrations.
pub async fn open(path: &Path) -> Result<SqlitePool, Box<dyn std::error::Error>> {
    tokio::fs::create_dir_all(path.parent().ok_or("Invalid database path")?).await?;
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        .pragma("cache_size", "-8192")
        .pragma("temp_store", "MEMORY")
        .pragma("mmap_size", "67108864")
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Full)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}
