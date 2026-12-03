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

    ensure_canonical_nutrients(&db).await?;
    ensure_ingredient_columns(&db).await?;
    analyze_if_needed(&db).await?;

    Ok(db)
}

/// Makes sure the nutrient catalogue contains the entries the import pipeline
/// derives (currently the Omega aggregates). The upstream migration rebuilds
/// `nutrients` from provider data, which does not include them; `INSERT OR
/// IGNORE` keeps this idempotent and never rewrites an upstream definition.
async fn ensure_canonical_nutrients(db: &DatabaseConnection) -> Result<(), DbErr> {
    // A database without the schema is initialized by the container entrypoint;
    // leaving it untouched here keeps the existing first-request failure mode.
    let has_table = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'nutrients'".to_owned(),
        ))
        .await?
        .is_some();

    if !has_table {
        return Ok(());
    }

    for (id, name, category, unit) in crate::services::nutrition::CANONICAL_NUTRIENTS {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT OR IGNORE INTO nutrients (id, name, category, default_unit) \
             VALUES (?1, ?2, ?3, ?4)",
            [
                (*id).into(),
                (*name).into(),
                (*category).into(),
                (*unit).into(),
            ],
        ))
        .await?;
    }

    Ok(())
}

/// Columns added to `ingredients` after the catalogue was first created.
/// New databases get them from `schema.sql`; the `ALTER TABLE` keeps an
/// existing database usable without a re-import.
const INGREDIENT_COLUMNS: &[(&str, &str)] = &[
    (
        "serving_size",
        "ALTER TABLE ingredients ADD COLUMN serving_size REAL",
    ),
    (
        "serving_unit",
        "ALTER TABLE ingredients ADD COLUMN serving_unit TEXT",
    ),
];

async fn ensure_ingredient_columns(db: &DatabaseConnection) -> Result<(), DbErr> {
    // A database without the schema is initialized by the container entrypoint;
    // leaving it untouched here keeps the existing first-request failure mode.
    let has_table = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'ingredients'".to_owned(),
        ))
        .await?
        .is_some();

    if !has_table {
        return Ok(());
    }

    for (column, ddl) in INGREDIENT_COLUMNS {
        let has_column = db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT 1 FROM pragma_table_info('ingredients') WHERE name = ?1".to_owned(),
                [(*column).into()],
            ))
            .await?
            .is_some();

        if has_column {
            continue;
        }

        db.execute_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            (*ddl).to_owned(),
        ))
        .await?;

        info!(column = *column, "added ingredients column");
    }

    Ok(())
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
