use db_common::database::{analyze_if_needed, sqlite_options};
use sea_orm::{ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, DbErr, Statement};
use tracing::info;

pub async fn connect() -> Result<DatabaseConnection, DbErr> {
    let db = Database::connect(sqlite_options("sqlite://nutrition.db?mode=rwc")).await?;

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
