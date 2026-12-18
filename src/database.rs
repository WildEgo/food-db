use db_common::database::postgres_options;
use sea_orm::{
    ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, DbErr, Statement,
    TransactionTrait,
};
use tracing::info;

pub async fn connect() -> Result<DatabaseConnection, DbErr> {
    let database_url = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/food".to_string());
    let db = Database::connect(postgres_options(&database_url)).await?;

    init_schema(&db).await?;
    ensure_canonical_nutrients(&db).await?;
    ensure_ingredient_columns(&db).await?;

    Ok(db)
}

const SCHEMA_STATEMENTS: &[&str] = &[
    r#"CREATE EXTENSION IF NOT EXISTS unaccent SCHEMA public"#,
    r#"CREATE OR REPLACE FUNCTION immutable_unaccent(text)
        RETURNS text AS $$
            SELECT public.unaccent('public.unaccent'::regdictionary, $1);
        $$ LANGUAGE sql IMMUTABLE PARALLEL SAFE STRICT"#,
    r#"CREATE TABLE IF NOT EXISTS ingredients (
        id BIGSERIAL PRIMARY KEY,
        source TEXT,
        source_id TEXT,
        barcode TEXT,
        brand TEXT,
        kcal DOUBLE PRECISION NOT NULL DEFAULT 0,
        protein DOUBLE PRECISION NOT NULL DEFAULT 0,
        carbs DOUBLE PRECISION NOT NULL DEFAULT 0,
        fat DOUBLE PRECISION NOT NULL DEFAULT 0,
        fiber DOUBLE PRECISION NOT NULL DEFAULT 0,
        serving_size DOUBLE PRECISION,
        serving_unit TEXT,
        last_sync_at TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        UNIQUE(source, source_id)
    )"#,
    r#"CREATE TABLE IF NOT EXISTS ingredient_locales (
        id BIGSERIAL PRIMARY KEY,
        ingredient_id BIGINT NOT NULL REFERENCES ingredients(id) ON DELETE CASCADE,
        locale TEXT NOT NULL,
        name TEXT NOT NULL,
        UNIQUE(ingredient_id, locale)
    )"#,
    r#"CREATE TABLE IF NOT EXISTS nutrients (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        category TEXT NOT NULL,
        default_unit TEXT NOT NULL
    )"#,
    r#"CREATE TABLE IF NOT EXISTS ingredient_nutrients (
        source_record_id TEXT PRIMARY KEY,
        sort_order BIGINT NOT NULL DEFAULT 0,
        ingredient_id BIGINT NOT NULL REFERENCES ingredients(id) ON DELETE CASCADE,
        nutrient_id TEXT NOT NULL REFERENCES nutrients(id),
        amount DOUBLE PRECISION NOT NULL,
        unit TEXT NOT NULL
    )"#,
    r#"CREATE INDEX IF NOT EXISTS idx_ingredient_locales_name
        ON ingredient_locales(LOWER(name))"#,
    r#"CREATE INDEX IF NOT EXISTS idx_ingredient_locales_locale
        ON ingredient_locales(locale, LOWER(name))"#,
    r#"CREATE INDEX IF NOT EXISTS idx_ingredients_barcode
        ON ingredients(barcode)"#,
    r#"CREATE INDEX IF NOT EXISTS idx_ingredients_similarity
        ON ingredients(kcal, protein, carbs, fat, source, id)
        WHERE kcal > 0"#,
    r#"CREATE INDEX IF NOT EXISTS idx_ingredient_nutrients_nutrient
        ON ingredient_nutrients(nutrient_id, amount)"#,
    r#"CREATE INDEX IF NOT EXISTS idx_ingredient_nutrients_lookup
        ON ingredient_nutrients(ingredient_id, nutrient_id)"#,
    r#"CREATE INDEX IF NOT EXISTS idx_ingredient_locales_fts
        ON ingredient_locales USING GIN (to_tsvector('simple', immutable_unaccent(name)))"#,
    r#"CREATE INDEX IF NOT EXISTS idx_ingredients_brand_fts
        ON ingredients USING GIN (to_tsvector('simple', immutable_unaccent(COALESCE(brand, ''))))"#,
];

async fn init_schema(db: &DatabaseConnection) -> Result<(), DbErr> {
    let tx = db.begin().await?;
    for stmt in SCHEMA_STATEMENTS {
        tx.execute_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            (*stmt).to_owned(),
        ))
        .await?;
    }
    tx.commit().await?;
    info!("verified food-db PostgreSQL schema");
    Ok(())
}

/// Makes sure the nutrient catalogue contains the entries the import pipeline
/// derives (currently the Omega aggregates).
async fn ensure_canonical_nutrients(db: &DatabaseConnection) -> Result<(), DbErr> {
    for (id, name, category, unit) in crate::services::nutrition::CANONICAL_NUTRIENTS {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO nutrients (id, name, category, default_unit) \
             VALUES ($1, $2, $3, $4) \
             ON CONFLICT (id) DO NOTHING",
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

const INGREDIENT_COLUMNS: &[(&str, &str)] = &[
    (
        "serving_size",
        "ALTER TABLE ingredients ADD COLUMN IF NOT EXISTS serving_size DOUBLE PRECISION",
    ),
    (
        "serving_unit",
        "ALTER TABLE ingredients ADD COLUMN IF NOT EXISTS serving_unit TEXT",
    ),
];

const INGREDIENT_INDEXES: &[&str] = &[
    "DROP INDEX IF EXISTS idx_ingredients_macros",
    "CREATE INDEX IF NOT EXISTS idx_ingredients_similarity \
     ON ingredients(kcal, protein, carbs, fat, source, id) WHERE kcal > 0",
];

async fn ensure_ingredient_columns(db: &DatabaseConnection) -> Result<(), DbErr> {
    for (_, ddl) in INGREDIENT_COLUMNS {
        db.execute_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            (*ddl).to_owned(),
        ))
        .await?;
    }

    for ddl in INGREDIENT_INDEXES {
        db.execute_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            (*ddl).to_owned(),
        ))
        .await?;
    }

    Ok(())
}
