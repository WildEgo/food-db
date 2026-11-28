use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, DbErr,
    Statement,
    sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous},
};
use std::time::{Duration, Instant};
use tracing::info;

/// Byte cap for the page cache (64 MiB); the catalogue is only a few MiB today,
/// so the hot tables stay resident.
const CACHE_SIZE_KIB: &str = "-65536";

/// Address space mapped for the database file (256 MiB); reads go through the
/// mapping instead of `read()` syscalls.
const MMAP_SIZE_BYTES: &str = "268435456";

pub async fn connect() -> Result<DatabaseConnection, DbErr> {
    let mut options = ConnectOptions::new("sqlite://nutrition.db?mode=rwc");

    options
        .max_connections(5)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(10))
        .sqlx_logging(false)
        // Per-connection settings. WAL lets readers proceed while an import is
        // writing, NORMAL drops the per-commit fsync that FULL requires, and the
        // larger caches keep the active tables in memory.
        .map_sqlx_sqlite_opts(|opts: SqliteConnectOptions| {
            opts.journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal)
                .busy_timeout(Duration::from_secs(5))
                .foreign_keys(true)
                .pragma("cache_size", CACHE_SIZE_KIB)
                .pragma("mmap_size", MMAP_SIZE_BYTES)
                .pragma("temp_store", "MEMORY")
                // Refresh the planner's statistics when the pool closes.
                .optimize_on_close(true, Some(400))
        });

    let db = Database::connect(options).await?;

    analyze_if_needed(&db).await?;

    Ok(db)
}

/// The query planner works without statistics, but picks its indexes poorly.
/// `ANALYZE` is only run when the database has never been analysed; afterwards
/// `PRAGMA optimize` (on close) keeps the statistics fresh.
async fn analyze_if_needed(db: &DatabaseConnection) -> Result<(), DbErr> {
    let has_stats = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sqlite_stat1'".to_owned(),
        ))
        .await?
        .is_some();

    if has_stats {
        return Ok(());
    }

    let started = Instant::now();
    db.execute_raw(Statement::from_string(
        DatabaseBackend::Sqlite,
        "ANALYZE".to_owned(),
    ))
    .await?;
    info!(
        elapsed_ms = started.elapsed().as_millis(),
        "no query planner statistics found, ANALYZE completed"
    );

    Ok(())
}
