use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, FromQueryResult, Statement,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    services::ingredients::{FindIngredientResponse, PaginationMeta},
    sql,
};

/// How the nutritional distance between two ingredients is measured.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SimilarityMode {
    /// Compare the share of calories supplied by each macro. Ignores portion
    /// size, so two foods with the same macro split score 0.0 even if their
    /// energy density differs.
    #[default]
    Ratio,
    /// Compare the absolute kcal, protein, carbs and fat amounts per 100g,
    /// weighting protein and fat above kcal and carbs.
    Total,
}

/// Similarity results plus the mode that produced the distances, so a client
/// can render `similarity_distance` with the right meaning.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SimilarResponse {
    pub reference_id: i64,
    pub mode: SimilarityMode,
    pub data: Vec<FindIngredientResponse>,
    pub pagination: PaginationMeta,
}

/// Cached pages are reused for this long. Imports invalidate the cache at once,
/// so the TTL only bounds staleness from changes made outside the API.
const CACHE_TTL: Duration = Duration::from_secs(300);

/// Cap on cached pages; the neighbour lists are small and bounded by popularity.
const CACHE_CAPACITY: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    ingredient_id: i64,
    mode: u8,
    page: i64,
    per_page: i64,
    locale: String,
    usda_only: bool,
}

fn cache() -> &'static Mutex<HashMap<CacheKey, (Instant, SimilarResponse)>> {
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, (Instant, SimilarResponse)>>> = OnceLock::new();

    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drops every cached neighbour list. Called after records are imported, since
/// an import can change the ranking of every other ingredient.
pub fn invalidate_cache() {
    if let Ok(mut cache) = cache().lock() {
        cache.clear();
    }
}

fn cached_result(key: &CacheKey) -> Option<SimilarResponse> {
    let cache = cache().lock().ok()?;
    let (stored_at, response) = cache.get(key)?;

    (stored_at.elapsed() < CACHE_TTL).then(|| response.clone())
}

fn store_result(key: CacheKey, response: &SimilarResponse) {
    let Ok(mut cache) = cache().lock() else {
        return;
    };

    // Drop expired pages first, then evict only the oldest entry when still at
    // capacity, instead of throwing every cached neighbour list away.
    cache.retain(|_, (stored_at, _)| stored_at.elapsed() < CACHE_TTL);
    if cache.len() >= CACHE_CAPACITY
        && let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, (stored_at, _))| *stored_at)
            .map(|(key, _)| key.clone())
    {
        cache.remove(&oldest);
    }

    cache.insert(key, (Instant::now(), response.clone()));
}

/// Compute the total number of comparable ingredients for a reference ingredient
/// (all comparable ingredients except the reference itself). When `usda_only`
/// is set, only USDA (generic) foods are counted.
pub async fn count_similar(
    db: &DatabaseConnection,
    ingredient_id: i64,
    usda_only: bool,
) -> Result<i64, DbErr> {
    let stmt = Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        sql::SIMILAR_INGREDIENTS_COUNT,
        [ingredient_id.into(), (usda_only as i64).into()],
    );
    let row = db.query_one_raw(stmt).await?;

    Ok(row
        .as_ref()
        .map(|r| r.try_get("", "total").unwrap_or(0))
        .unwrap_or(0))
}

/// Find ingredients that resemble the reference, ranked by the chosen
/// [`SimilarityMode`]. Lower `similarity_distance` means more similar.
pub async fn find_similar(
    db: &DatabaseConnection,
    ingredient_id: i64,
    locale: &str,
    mode: SimilarityMode,
    usda_only: bool,
    page: i64,
    per_page: i64,
) -> Result<SimilarResponse, DbErr> {
    let page = page.max(1);
    let per_page = per_page.clamp(1, 100);
    let offset = (page - 1) * per_page;

    let key = CacheKey {
        ingredient_id,
        mode: match mode {
            SimilarityMode::Ratio => 0,
            SimilarityMode::Total => 1,
        },
        page,
        per_page,
        locale: locale.to_string(),
        usda_only,
    };

    if let Some(cached) = cached_result(&key) {
        tracing::debug!(
            ingredient_id,
            ?mode,
            usda_only,
            page,
            per_page,
            "similarity cache hit"
        );

        return Ok(cached);
    }

    let total = count_similar(db, ingredient_id, usda_only).await?;

    let query = match mode {
        SimilarityMode::Ratio => sql::SIMILAR_INGREDIENTS_RATIO,
        SimilarityMode::Total => sql::SIMILAR_INGREDIENTS_TOTAL,
    };

    let statement = Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        query,
        [
            ingredient_id.into(),
            locale.into(),
            ingredient_id.into(),
            per_page.into(),
            offset.into(),
            (usda_only as i64).into(),
        ],
    );

    let data = FindIngredientResponse::find_by_statement(statement)
        .all(db)
        .await?;

    let response = SimilarResponse {
        reference_id: ingredient_id,
        mode,
        data,
        pagination: PaginationMeta::new(total, page, per_page),
    };

    store_result(key, &response);

    Ok(response)
}
