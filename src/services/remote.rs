//! On-demand access to external food catalogues.
//!
//! Two providers are supported: Open Food Facts (barcode-addressed products)
//! and USDA FoodData Central (FDC ids). Remote records are normalized into the
//! same shape the local API uses and imported into `nutrition.db`, so search
//! results always carry a local ingredient id.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use reqwest::{Client, StatusCode};
use sea_orm::{
    ConnectionTrait, DatabaseBackend::Postgres, DatabaseConnection, DbErr, FromQueryResult,
    Statement, TransactionTrait, Value,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use thiserror::Error;
use tokio::{
    sync::{OnceCell, Semaphore},
    task::JoinSet,
};
use tracing::{debug, warn};
use utoipa::ToSchema;

use crate::{
    services::{
        ingredients::{self, FindIngredientFilter, IngredientDetailResponse, PaginatedIngredients},
        nutrition::{
            self, Macros, NutrientDefinition, NutrientDefinitions, NutrientValue, convert_amount,
            round, serving_grams_from_label, standardize,
        },
    },
    sql,
};

const OFF_PRODUCT_URL: &str = "https://world.openfoodfacts.org/api/v2/product/{code}.json";
const OFF_SEARCH_URL: &str = "https://search.openfoodfacts.org/search";
const USDA_SEARCH_URL: &str = "https://api.nal.usda.gov/fdc/v1/foods/search";
const USDA_FOOD_URL: &str = "https://api.nal.usda.gov/fdc/v1/food/{id}";

/// USDA requires a personal API key; without it those endpoints report that
/// they are unavailable instead of failing with a generic upstream error.
const USDA_API_KEY_ENV: &str = "USDA_API_KEY";

/// Product lookups used to resolve one page of Open Food Facts search hits.
/// Bounded so a page of hits stays a short, polite burst.
const OFF_RESOLVE_CONCURRENCY: usize = 8;

/// Open Food Facts nutrient keys whose values are reported in grams per
/// 100 g, mapped to the nutrient ids used by this database. Keys without a
/// canonical id here are ignored, which keeps both providers on one vocabulary.
const OFF_NUTRIENTS: &[(&str, &str)] = &[
    ("saturated-fat_100g", "606"),
    ("trans-fat_100g", "605"),
    ("monounsaturated-fat_100g", "645"),
    ("polyunsaturated-fat_100g", "646"),
    ("omega-3-fat_100g", nutrition::OMEGA_3),
    ("omega-6-fat_100g", nutrition::OMEGA_6),
    ("omega-9-fat_100g", nutrition::OMEGA_9),
    ("cholesterol_100g", "601"),
    ("sodium_100g", "307"),
    ("salt_100g", "10307"),
    ("sugars_100g", "269"),
    ("added-sugars_100g", "539"),
    ("starch_100g", "209"),
    ("water_100g", "255"),
    ("calcium_100g", "301"),
    ("iron_100g", "303"),
    ("magnesium_100g", "304"),
    ("potassium_100g", "306"),
    ("zinc_100g", "309"),
    ("copper_100g", "312"),
    ("manganese_100g", "315"),
    ("selenium_100g", "317"),
    ("vitamin-a_100g", "320"),
    ("vitamin-c_100g", "401"),
    ("vitamin-d_100g", "328"),
    ("vitamin-b1_100g", "404"),
    ("vitamin-b2_100g", "405"),
    ("vitamin-pp_100g", "406"),
    ("vitamin-b6_100g", "415"),
    ("vitamin-b9_100g", "417"),
    ("vitamin-b12_100g", "418"),
    ("vitamin-k_100g", "430"),
];

/// USDA nutrient numbers that map onto the macro columns instead of the
/// nutrient breakdown.
const USDA_MACRO_NUMBERS: &[&str] = &["203", "204", "205", "208", "291"];

#[derive(Debug, Error)]
pub enum RemoteError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    BadRequest(String),
    /// The provider is configured but not usable here (missing API key).
    #[error("{0}")]
    Unavailable(String),
    /// The provider answered with an error or malformed payload.
    #[error("{0}")]
    Upstream(String),
    #[error(transparent)]
    Db(#[from] DbErr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum ExternalSource {
    #[serde(rename = "openfoodfacts")]
    OpenFoodFacts,
    #[serde(rename = "usda")]
    Usda,
}

impl ExternalSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ExternalSource::OpenFoodFacts => "openfoodfacts",
            ExternalSource::Usda => "usda",
        }
    }
}

pub type ExternalNutrient = NutrientValue;

/// A remote record, normalized to the local API's vocabulary.
#[derive(Debug, Clone, Serialize)]
pub struct ExternalIngredient {
    pub source: ExternalSource,
    /// Barcode for Open Food Facts, FDC id for USDA.
    pub source_id: String,
    pub name: String,
    pub brand: Option<String>,
    pub barcode: Option<String>,
    pub kcal: Option<f64>,
    pub protein: Option<f64>,
    pub carbs: Option<f64>,
    pub fat: Option<f64>,
    pub fiber: Option<f64>,
    /// Grams in one serving, when the provider reports a weight per serving.
    pub serving_size: Option<f64>,
    /// Name of one serving ("pill", "scoop", ...); providers do not report one,
    /// so this is only set on custom ingredients.
    pub serving_unit: Option<String>,
    pub nutrients: Vec<ExternalNutrient>,
    /// Local ingredient id when this record was already imported.
    pub imported_id: Option<i64>,
}

/// Search the local catalogue, complementing it with the external catalogues.
///
/// A local miss is answered inline: the providers are queried, their hits are
/// imported, and the caller receives ordinary ingredients with local ids. When
/// the local catalogue already has matches they are returned immediately and the
/// provider lookup runs in the background, so the response is never delayed but
/// later visits still get the extra records now stored locally.
pub async fn find_with_fallback(
    db: &DatabaseConnection,
    client: &Client,
    locale: &str,
    filters: FindIngredientFilter,
) -> Result<PaginatedIngredients, RemoteError> {
    let local = ingredients::find(db, locale, filters.clone()).await?;

    // Filters the providers cannot model (brand, empty or tiny queries, paging a
    // barcode) are local-only, so there is nothing to fetch.
    let Some(query) = ProviderQuery::from_filters(&filters) else {
        return Ok(local);
    };

    if local.pagination.total > 0 {
        refresh_in_background(db, client, locale, query);

        return Ok(local);
    }

    // A local miss has to be answered inline, but only once per cooldown: the
    // second identical miss means the providers genuinely have nothing and
    // should not be asked again.
    if !claim_refresh(&query.cache_key(locale)) {
        debug!(query = %query.label(), "providers already asked for this query recently");

        return Ok(local);
    }

    let results = fetch_and_import(db, client, locale, query).await?;

    if results.items.is_empty() {
        return Ok(local);
    }

    // Re-run the local query now that the records are imported: providers do
    // not know about the local filters (numeric bounds, brand), so this is what
    // keeps filtering and pagination consistent for a fetched page.
    Ok(ingredients::find(db, locale, filters).await?)
}

/// A provider query derived from the local filters, keeping only the cases the
/// providers can answer.
#[derive(Debug, Clone)]
enum ProviderQuery {
    /// Exact Open Food Facts lookup for a barcode-shaped query.
    Barcode { code: String },
    /// Free-text search across the providers.
    Search {
        query: String,
        page: i64,
        limit: i64,
    },
}

impl ProviderQuery {
    fn from_filters(filters: &FindIngredientFilter) -> Option<Self> {
        let search = filters
            .search
            .as_deref()
            .map(str::trim)
            .filter(|search| !search.is_empty())?;

        // Providers need a little more signal than a single character.
        if search.chars().count() < 2 {
            return None;
        }

        // A brand filter is local-only; provider results cannot honour it.
        if filters
            .brand
            .as_deref()
            .is_some_and(|brand| !brand.trim().is_empty())
        {
            return None;
        }

        let page = filters.page.unwrap_or(1).max(1);
        let per_page = filters.limit.unwrap_or(20).clamp(1, 25);

        // Barcode-shaped queries are answered exactly, never with a fuzzy
        // search, and a barcode has a single page.
        if is_barcode_query(search) {
            (page == 1).then(|| ProviderQuery::Barcode {
                code: search.to_string(),
            })
        } else {
            Some(ProviderQuery::Search {
                query: search.to_string(),
                page,
                limit: per_page,
            })
        }
    }

    fn cache_key(&self, locale: &str) -> String {
        match self {
            ProviderQuery::Barcode { code, .. } => format!("barcode:{locale}:{code}"),
            ProviderQuery::Search { query, page, .. } => {
                format!("search:{locale}:{page}:{query}")
            }
        }
    }

    /// Human-readable form for logs; never includes the whole filter set.
    fn label(&self) -> String {
        match self {
            ProviderQuery::Barcode { code, .. } => format!("barcode {code}"),
            ProviderQuery::Search { query, page, .. } => format!("search {query:?} page {page}"),
        }
    }
}

/// Provider hits, imported and read back as local ingredients.
struct ImportedResults {
    items: Vec<IngredientDetailResponse>,
}

/// Queries the providers for `query` and imports every record that is new,
/// returning the local ingredients they map to.
async fn fetch_and_import(
    db: &DatabaseConnection,
    client: &Client,
    locale: &str,
    query: ProviderQuery,
) -> Result<ImportedResults, RemoteError> {
    match query {
        ProviderQuery::Barcode { code, .. } => {
            let Some(item) =
                lookup(db, client, locale, ExternalSource::OpenFoodFacts, &code).await?
            else {
                return Ok(ImportedResults { items: Vec::new() });
            };

            let ingredient = import_item(db, locale, &item).await?;
            optimize_planner_stats(db).await;

            Ok(ImportedResults {
                items: vec![ingredient],
            })
        }
        ProviderQuery::Search { query, page, limit } => {
            let (items, _total) = search_providers(db, client, &query, page, limit).await?;

            // Insert the new records, then read the whole page back in two
            // queries instead of two per result.
            let mut ids = Vec::with_capacity(items.len());
            for item in &items {
                let id = match item.imported_id {
                    Some(id) => id,
                    None => insert(db, item).await?,
                };
                ids.push(id);
            }

            let details = ingredients::find_details_by_ids(db, locale, &ids).await?;
            let mut results = Vec::with_capacity(ids.len());
            for id in ids {
                let detail = details.get(&id).cloned().ok_or_else(|| {
                    RemoteError::Upstream("imported ingredient could not be read back".into())
                })?;
                results.push(detail);
            }

            optimize_planner_stats(db).await;

            Ok(ImportedResults { items: results })
        }
    }
}

/// Runs the provider lookup for an already answered query without making the
/// caller wait for it.
fn refresh_in_background(
    db: &DatabaseConnection,
    client: &Client,
    locale: &str,
    query: ProviderQuery,
) {
    // Each refresh holds a database connection, so a burst of distinct queries
    // must not spawn unbounded tasks. A saturated pool simply skips the
    // refresh: it is opportunistic anyway.
    let Ok(slot) = background_refresh_slots().clone().try_acquire_owned() else {
        debug!("background refresh already saturated");
        return;
    };

    let key = query.cache_key(locale);

    if !claim_refresh(&key) {
        return;
    }

    let db = db.clone();
    let client = client.clone();
    let locale = locale.to_string();
    let label = query.label();

    tokio::spawn(async move {
        let _slot = slot;
        debug!(query = %label, "refreshing external results in the background");

        match fetch_and_import(&db, &client, &locale, query).await {
            Ok(results) => debug!(
                query = %label,
                records = results.items.len(),
                "background refresh finished"
            ),
            // A failing provider must never surface as a broken search.
            Err(err) => warn!(query = %label, error = %err, "background refresh failed"),
        }
    });
}

/// Background provider refreshes allowed at once.
const MAX_BACKGROUND_REFRESHES: usize = 2;

fn background_refresh_slots() -> &'static Arc<Semaphore> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();

    SLOTS.get_or_init(|| Arc::new(Semaphore::new(MAX_BACKGROUND_REFRESHES)))
}

/// How long a query is left alone after a provider lookup, so repeated requests
/// for the same term do not hammer the providers.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(10 * 60);

fn refresh_registry() -> &'static Mutex<HashMap<String, Instant>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Returns `true` the first time a query is seen within the cooldown window.
fn claim_refresh(key: &str) -> bool {
    let now = Instant::now();
    let mut registry = refresh_registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    registry.retain(|_, started| now.duration_since(*started) < REFRESH_COOLDOWN);

    if registry.contains_key(key) {
        return false;
    }

    registry.insert(key.to_string(), now);

    true
}

/// Barcodes exist beyond the GTIN lengths we store, so treat any 4-14 digit
/// query as a barcode.
fn is_barcode_query(query: &str) -> bool {
    (4..=14).contains(&query.len()) && query.bytes().all(|b| b.is_ascii_digit())
}

/// Free-text search across providers, Open Food Facts first and USDA as a
/// second pass when it is configured and Open Food Facts has no hits.
async fn search_providers(
    db: &DatabaseConnection,
    client: &Client,
    query: &str,
    page: i64,
    limit: i64,
) -> Result<(Vec<ExternalIngredient>, Option<i64>), RemoteError> {
    let defs = nutrient_definitions(db).await?;

    let (mut items, mut total) = search_openfoodfacts(client, defs, query, page, limit).await?;

    if items.is_empty() && usda_configured() {
        (items, total) = search_usda(client, defs, query, page, limit).await?;
    }

    // Records without a provider id cannot be stored or addressed again.
    items.retain(|item| !item.source_id.trim().is_empty());

    let imported = find_imported_ids(db, &items).await?;
    for item in &mut items {
        let key = (item.source.as_str().to_string(), item.source_id.clone());
        item.imported_id = imported.get(&key).copied();
    }

    Ok((items, total))
}

/// Store a remote record (or reuse it when already imported) and read it back
/// as a local ingredient.
pub async fn import_item(
    db: &DatabaseConnection,
    locale: &str,
    item: &ExternalIngredient,
) -> Result<IngredientDetailResponse, RemoteError> {
    let id = match item.imported_id {
        Some(id) => id,
        None => insert(db, item).await?,
    };

    ingredients::find_detail_by_id(db, locale, id)
        .await?
        .ok_or_else(|| RemoteError::Upstream("imported ingredient could not be read back".into()))
}

/// Fetch a single record by barcode or FDC id. Records that were already
/// imported are served from the local database, so once a record is synced it
/// is fetched by its external identity without another provider request.
pub async fn lookup(
    db: &DatabaseConnection,
    client: &Client,
    locale: &str,
    source: ExternalSource,
    external_id: &str,
) -> Result<Option<ExternalIngredient>, RemoteError> {
    let external_id = clean_external_id(source, external_id)?;

    if let Some(item) = local_ingredient(db, locale, source, &external_id).await? {
        return Ok(Some(item));
    }

    let defs = nutrient_definitions(db).await?;

    let item = match source {
        ExternalSource::OpenFoodFacts => lookup_openfoodfacts(client, defs, &external_id).await?,
        ExternalSource::Usda => lookup_usda(client, defs, &external_id).await?,
    };

    Ok(item)
}

/// Resolves one provider reference, importing it when the provider has it.
/// Returns `None` when the reference is valid but neither local nor the provider knows it.
pub async fn lookup_one(
    db: &DatabaseConnection,
    client: &Client,
    locale: &str,
    source: ExternalSource,
    external_id: &str,
) -> Result<Option<IngredientDetailResponse>, RemoteError> {
    let Some(item) = lookup(db, client, locale, source, external_id).await? else {
        return Ok(None);
    };

    let ingredient = import_item(db, locale, &item).await?;
    optimize_planner_stats(db).await;
    Ok(Some(ingredient))
}

// ---------------------------------------------------------------------------
// Batch lookup
// ---------------------------------------------------------------------------

/// The most distinct references one batch lookup accepts. A client syncing a
/// large export collects its unique references and sends them a page at a time,
/// so the cap bounds both the latency and the provider burst of one request.
pub const MAX_BATCH_REFERENCES: usize = 20;

/// How many references a batch resolves at the same time. A reference missing
/// locally costs one provider round trip, so a few run together.
const BATCH_CONCURRENCY: usize = 5;

/// One catalogue reference, in the shape the old export used: an
/// `ingredient_source` and an `ingredient_source_id`.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct BatchReference {
    /// `openfoodfacts` for a barcode or `usda` for an FDC id.
    pub source: ExternalSource,
    /// Barcode for `openfoodfacts`, FDC id for `usda`.
    pub id: String,
}

/// The body of a batch lookup: up to [`MAX_BATCH_REFERENCES`] distinct references.
#[derive(Debug, Clone, Deserialize, Serialize, ToSchema)]
pub struct BatchLookupRequest {
    pub items: Vec<BatchReference>,
}

/// A reference that resolved to a stored ingredient, with its local id.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BatchFoundIngredient {
    /// The provider that was asked.
    pub source: ExternalSource,
    /// The reference as it was sent.
    pub id: String,
    pub ingredient: IngredientDetailResponse,
}

/// Why a reference could not be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BatchMissStatus {
    /// Neither the database nor the provider has the reference.
    NotFound,
    /// The reference is not a valid barcode or FDC id.
    Invalid,
    /// The provider failed for this reference; the others still answer.
    Error,
}

/// A reference that could not be resolved, and why.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BatchMissingReference {
    /// The provider that was asked.
    pub source: ExternalSource,
    /// The reference as it was sent.
    pub id: String,
    pub status: BatchMissStatus,
    /// What went wrong, for an invalid reference or a provider failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The answer for a whole batch. Both lists keep the order they were sent in, so
/// a client can walk its own rows once and look each reference up.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BatchLookupResponse {
    /// References that resolved to a stored ingredient.
    pub ingredients: Vec<BatchFoundIngredient>,
    /// References that could not be resolved.
    pub missing: Vec<BatchMissingReference>,
    /// How many distinct references the batch carried.
    pub requested: usize,
}

/// Drops repeated references, keeping the first of each, so a client can send
/// every row of an export and still pay one lookup per food.
pub fn unique_references(items: Vec<BatchReference>) -> Vec<BatchReference> {
    let mut seen = HashMap::new();
    let mut unique = Vec::new();

    for item in items {
        let key = (
            item.source.as_str().to_string(),
            item.id.trim().to_lowercase(),
        );
        if seen.insert(key, ()).is_none() {
            unique.push(item);
        }
    }

    unique
}

/// Resolves many references in one request. A record already imported answers
/// from the database without a provider call; a local miss is fetched from the
/// provider and imported, so the caller gets a stable local id for every food it
/// can sync.
pub async fn lookup_batch(
    db: &DatabaseConnection,
    client: &Client,
    locale: &str,
    references: Vec<BatchReference>,
) -> BatchLookupResponse {
    let requested = references.len();
    let mut results: Vec<Option<Resolved>> = (0..requested).map(|_| None).collect();
    let semaphore = Arc::new(Semaphore::new(BATCH_CONCURRENCY));
    let mut tasks = JoinSet::new();

    for (index, reference) in references.iter().cloned().enumerate() {
        let db = db.clone();
        let client = client.clone();
        let locale = locale.to_string();
        let semaphore = Arc::clone(&semaphore);

        tasks.spawn(async move {
            let _permit = semaphore.acquire_owned().await;
            (
                index,
                resolve_reference(&db, &client, &locale, reference).await,
            )
        });
    }

    while let Some(joined) = tasks.join_next().await {
        if let Ok((index, result)) = joined {
            results[index] = Some(result);
        }
    }
    optimize_planner_stats(db).await;

    let mut ingredients = Vec::new();
    let mut missing = Vec::new();

    for (index, resolved) in results.into_iter().enumerate() {
        let reference = &references[index];
        let id = reference.id.trim().to_string();

        // A task that did not report back still leaves a row the client can see.
        match resolved.unwrap_or(Resolved::Missing(
            BatchMissStatus::Error,
            Some("the lookup did not finish".into()),
        )) {
            Resolved::Found(ingredient) => ingredients.push(BatchFoundIngredient {
                source: reference.source,
                id,
                ingredient,
            }),
            Resolved::Missing(status, message) => missing.push(BatchMissingReference {
                source: reference.source,
                id,
                status,
                message,
            }),
        }
    }

    BatchLookupResponse {
        ingredients,
        missing,
        requested,
    }
}

/// The outcome of one reference, before it is split into the two answer lists.
enum Resolved {
    Found(IngredientDetailResponse),
    Missing(BatchMissStatus, Option<String>),
}

async fn resolve_reference(
    db: &DatabaseConnection,
    client: &Client,
    locale: &str,
    reference: BatchReference,
) -> Resolved {
    match lookup(db, client, locale, reference.source, reference.id.trim()).await {
        Ok(Some(item)) => match import_item(db, locale, &item).await {
            Ok(ingredient) => Resolved::Found(ingredient),
            Err(err) => Resolved::Missing(BatchMissStatus::Error, Some(err.to_string())),
        },
        Ok(None) => Resolved::Missing(BatchMissStatus::NotFound, None),
        Err(RemoteError::BadRequest(message)) => {
            Resolved::Missing(BatchMissStatus::Invalid, Some(message))
        }
        Err(err) => Resolved::Missing(BatchMissStatus::Error, Some(err.to_string())),
    }
}

/// Rebuilds an already imported record from `nutrition.db` in the same shape
/// the providers return, so a synced record keeps answering after the provider
/// is unreachable (or, for USDA, unconfigured).
#[derive(Debug, FromQueryResult)]
struct LocalIngredient {
    id: i64,
    source_id: String,
    name: String,
    brand: Option<String>,
    barcode: Option<String>,
    kcal: Option<f64>,
    protein: Option<f64>,
    carbs: Option<f64>,
    fat: Option<f64>,
    fiber: Option<f64>,
    serving_size: Option<f64>,
    serving_unit: Option<String>,
}

async fn local_ingredient(
    db: &DatabaseConnection,
    locale: &str,
    source: ExternalSource,
    source_id: &str,
) -> Result<Option<ExternalIngredient>, DbErr> {
    let stmt = Statement::from_sql_and_values(
        Postgres,
        sql::INGREDIENT_BY_SOURCE,
        [locale.into(), source.as_str().into(), source_id.into()],
    );

    let Some(local) = LocalIngredient::find_by_statement(stmt).one(db).await? else {
        return Ok(None);
    };

    let stmt =
        Statement::from_sql_and_values(Postgres, sql::INGREDIENT_NUTRIENTS, [local.id.into()]);
    let nutrients = ingredients::NutrientAmount::find_by_statement(stmt)
        .all(db)
        .await?
        .into_iter()
        .map(|nutrient| ExternalNutrient {
            id: nutrient.id,
            name: nutrient.name,
            category: nutrient.category,
            amount: nutrient.amount,
            unit: nutrient.unit,
        })
        .collect();

    Ok(Some(ExternalIngredient {
        source,
        source_id: local.source_id,
        name: local.name,
        brand: local.brand,
        barcode: local.barcode,
        kcal: local.kcal,
        protein: local.protein,
        carbs: local.carbs,
        fat: local.fat,
        fiber: local.fiber,
        serving_size: local.serving_size,
        serving_unit: local.serving_unit,
        nutrients,
        imported_id: Some(local.id),
    }))
}

fn clean_external_id(source: ExternalSource, raw: &str) -> Result<String, RemoteError> {
    let id = raw.trim();

    match source {
        // Barcodes are numeric; codes shorter than 8 digits also exist in the
        // catalogue, so accept anything up to a GTIN-14 length.
        ExternalSource::OpenFoodFacts => {
            if (4..=14).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) {
                Ok(id.to_string())
            } else {
                Err(RemoteError::BadRequest(format!(
                    "{id:?} is not a valid Open Food Facts barcode"
                )))
            }
        }
        ExternalSource::Usda => {
            if !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) {
                Ok(id.to_string())
            } else {
                Err(RemoteError::BadRequest(format!(
                    "{id:?} is not a valid USDA FDC id"
                )))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Providers
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct OffProduct {
    code: Option<String>,
    product_name: Option<String>,
    #[serde(default)]
    brands: Json,
    #[serde(default)]
    nutriments: Json,
    #[serde(rename = "serving_quantity")]
    serving_quantity: Option<Json>,
    #[serde(rename = "serving_quantity_unit")]
    serving_quantity_unit: Option<String>,
    #[serde(rename = "serving_size")]
    serving_label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OffProductResponse {
    status: Option<i64>,
    product: Option<OffProduct>,
}

#[derive(Debug, Deserialize)]
struct OffSearchResponse {
    #[serde(default)]
    hits: Vec<OffSearchHit>,
    count: Option<i64>,
}

/// The search index only carries a product summary: nutrient values are not
/// part of it, so a hit is resolved to its full product record before import.
#[derive(Debug, Deserialize)]
struct OffSearchHit {
    code: Option<String>,
}

async fn search_openfoodfacts(
    client: &Client,
    defs: &NutrientDefinitions,
    query: &str,
    page: i64,
    limit: i64,
) -> Result<(Vec<ExternalIngredient>, Option<i64>), RemoteError> {
    let response = client
        .get(OFF_SEARCH_URL)
        .query(&[
            ("q", query.to_string()),
            ("page", page.to_string()),
            ("page_size", limit.to_string()),
            ("fields", "code".to_string()),
        ])
        .send()
        .await
        .map_err(upstream)?;

    let body: OffSearchResponse = json_body(response, "Open Food Facts").await?;

    let codes: Vec<String> = body
        .hits
        .into_iter()
        .filter_map(|hit| hit.code)
        .map(|code| code.trim().to_owned())
        .filter(|code| !code.is_empty())
        .collect();

    let products = resolve_off_products(client, codes).await;
    let results = products
        .into_iter()
        .map(|product| off_to_ingredient(product, defs))
        .collect();

    Ok((results, body.count))
}

/// Turns search hits into full product records, preserving the ranking. A hit
/// that cannot be resolved is dropped instead of failing the whole page.
async fn resolve_off_products(client: &Client, codes: Vec<String>) -> Vec<OffProduct> {
    let mut products: Vec<Option<OffProduct>> = Vec::new();
    products.resize_with(codes.len(), || None);

    let permits = Arc::new(Semaphore::new(OFF_RESOLVE_CONCURRENCY));
    let mut tasks = JoinSet::new();

    for (index, code) in codes.into_iter().enumerate() {
        let client = client.clone();
        let permits = permits.clone();

        tasks.spawn(async move {
            let _permit = permits.acquire_owned().await.ok()?;
            let product = fetch_off_product(&client, &code).await.ok().flatten()?;

            Some((index, product))
        });
    }

    while let Some(joined) = tasks.join_next().await {
        if let Ok(Some((index, product))) = joined {
            products[index] = Some(product);
        }
    }

    products.into_iter().flatten().collect()
}

/// Fetches one product record, or `None` when Open Food Facts does not know
/// the code.
async fn fetch_off_product(client: &Client, code: &str) -> Result<Option<OffProduct>, RemoteError> {
    let url = OFF_PRODUCT_URL.replace("{code}", code);
    let response = client
        .get(url)
        .query(&[(
            "fields",
            "code,product_name,brands,nutriments,serving_quantity,serving_quantity_unit,serving_size",
        )])
        .send()
        .await
        .map_err(upstream)?;

    // Unknown codes answer 200 with `status: 0`, not 404.
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }

    let body: OffProductResponse = json_body(response, "Open Food Facts").await?;

    if body.status == Some(0) {
        return Ok(None);
    }

    Ok(body.product)
}

async fn lookup_openfoodfacts(
    client: &Client,
    defs: &NutrientDefinitions,
    code: &str,
) -> Result<Option<ExternalIngredient>, RemoteError> {
    Ok(fetch_off_product(client, code)
        .await?
        .map(|product| off_to_ingredient(product, defs)))
}

fn off_to_ingredient(product: OffProduct, defs: &NutrientDefinitions) -> ExternalIngredient {
    let serving_size = off_serving_size(&product);
    let code = product.code.unwrap_or_default();
    let name = product
        .product_name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| code.clone());

    let mut macros = off_macros(&product.nutriments);
    let mut nutrients = off_nutrients(&product.nutriments, defs);

    standardize(&mut macros, &mut nutrients, defs);

    ExternalIngredient {
        source: ExternalSource::OpenFoodFacts,
        source_id: code.clone(),
        name,
        brand: brand_from_json(&product.brands),
        // Only keep codes that are a valid GTIN in the barcode column.
        barcode: crate::utils::clean_food_barcode(&code, false),
        kcal: macros.kcal,
        protein: macros.protein,
        carbs: macros.carbs,
        fat: macros.fat,
        fiber: macros.fiber,
        serving_size,
        serving_unit: None,
        nutrients,
        imported_id: None,
    }
}

/// The serving weight of an Open Food Facts product. `serving_quantity` is the
/// numeric form; labels such as "1 tbsp (15 g)" are only trusted when they
/// carry a gram amount.
fn off_serving_size(product: &OffProduct) -> Option<f64> {
    let unit = product
        .serving_quantity_unit
        .as_deref()
        .unwrap_or("g")
        .trim()
        .to_ascii_lowercase();

    if !unit.is_empty() && unit != "g" {
        return None;
    }

    product
        .serving_quantity
        .as_ref()
        .and_then(json_f64)
        .filter(|grams| grams.is_finite() && *grams > 0.0)
        .or_else(|| {
            product
                .serving_label
                .as_deref()
                .and_then(serving_grams_from_label)
        })
}

#[derive(Debug, Deserialize)]
struct UsdaSearchResponse {
    #[serde(default)]
    foods: Vec<UsdaFood>,
    #[serde(rename = "totalHits")]
    total_hits: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct UsdaFood {
    #[serde(rename = "fdcId")]
    fdc_id: i64,
    description: Option<String>,
    #[serde(rename = "brandOwner")]
    brand_owner: Option<String>,
    #[serde(rename = "foodNutrients", default)]
    food_nutrients: Vec<UsdaNutrient>,
    #[serde(rename = "servingSize")]
    serving_size: Option<f64>,
    #[serde(rename = "servingSizeUnit")]
    serving_size_unit: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UsdaNutrient {
    #[serde(rename = "nutrientNumber")]
    number: Option<Json>,
    #[serde(rename = "nutrientName")]
    _name: Option<String>,
    #[serde(rename = "unitName")]
    unit_name: Option<String>,
    value: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct UsdaFoodDetail {
    description: Option<String>,
    #[serde(rename = "brandOwner")]
    brand_owner: Option<String>,
    #[serde(rename = "foodNutrients", default)]
    food_nutrients: Vec<UsdaDetailedNutrient>,
    #[serde(rename = "servingSize")]
    serving_size: Option<f64>,
    #[serde(rename = "servingSizeUnit")]
    serving_size_unit: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UsdaDetailedNutrient {
    amount: Option<f64>,
    nutrient: Option<UsdaNutrientInfo>,
}

#[derive(Debug, Deserialize)]
struct UsdaNutrientInfo {
    number: Option<Json>,
    #[serde(rename = "name")]
    _name: Option<String>,
    #[serde(rename = "unitName")]
    unit_name: Option<String>,
}

async fn search_usda(
    client: &Client,
    defs: &NutrientDefinitions,
    query: &str,
    page: i64,
    limit: i64,
) -> Result<(Vec<ExternalIngredient>, Option<i64>), RemoteError> {
    let api_key = usda_api_key()?;

    let response = client
        .get(USDA_SEARCH_URL)
        .query(&[
            ("api_key", api_key),
            ("query", query.to_string()),
            ("pageSize", limit.to_string()),
            ("pageNumber", page.to_string()),
            ("dataType", "Foundation".to_string()),
            ("dataType", "SR Legacy".to_string()),
        ])
        .send()
        .await
        .map_err(upstream)?;

    let body: UsdaSearchResponse = json_body(response, "USDA FoodData Central").await?;

    let results = body
        .foods
        .into_iter()
        .map(|food| {
            let amounts = food
                .food_nutrients
                .iter()
                .filter_map(|n| {
                    Some((
                        json_to_string(n.number.as_ref()?)?,
                        n.unit_name.clone(),
                        n.value?,
                    ))
                })
                .collect::<Vec<_>>();

            usda_to_ingredient(
                food.fdc_id,
                food.description.unwrap_or_default(),
                food.brand_owner,
                usda_serving_size(food.serving_size, food.serving_size_unit.as_deref()),
                &amounts,
                defs,
            )
        })
        .collect();

    Ok((results, body.total_hits))
}

async fn lookup_usda(
    client: &Client,
    defs: &NutrientDefinitions,
    fdc_id: &str,
) -> Result<Option<ExternalIngredient>, RemoteError> {
    let api_key = usda_api_key()?;
    let url = USDA_FOOD_URL.replace("{id}", fdc_id);

    let response = client
        .get(url)
        .query(&[("api_key", api_key)])
        .send()
        .await
        .map_err(upstream)?;

    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }

    let body: UsdaFoodDetail = json_body(response, "USDA FoodData Central").await?;

    let amounts = body
        .food_nutrients
        .iter()
        .filter_map(|n| {
            let info = n.nutrient.as_ref()?;
            Some((
                json_to_string(info.number.as_ref()?)?,
                info.unit_name.clone(),
                n.amount?,
            ))
        })
        .collect::<Vec<_>>();

    let id = fdc_id
        .parse::<i64>()
        .map_err(|_| RemoteError::BadRequest(format!("{fdc_id:?} is not a valid FDC id")))?;

    Ok(Some(usda_to_ingredient(
        id,
        body.description.unwrap_or_default(),
        body.brand_owner,
        usda_serving_size(body.serving_size, body.serving_size_unit.as_deref()),
        &amounts,
        defs,
    )))
}

/// USDA reports a serving size with a unit that is sometimes a household
/// measure; only gram amounts describe a mass.
fn usda_serving_size(size: Option<f64>, unit: Option<&str>) -> Option<f64> {
    let size = size?;
    let unit = unit?.trim().to_ascii_lowercase();
    let is_mass = matches!(unit.as_str(), "g" | "gram" | "grams");

    (is_mass && size.is_finite() && size > 0.0).then_some(size)
}

/// USDA nutrient amounts are keyed by nutrient number; units come from the
/// local catalogue, which is also what decides which nutrients are kept.
fn usda_to_ingredient(
    fdc_id: i64,
    description: String,
    brand_owner: Option<String>,
    serving_size: Option<f64>,
    amounts: &[(String, Option<String>, f64)],
    defs: &NutrientDefinitions,
) -> ExternalIngredient {
    let macro_amount = |number: &str| {
        amounts
            .iter()
            .find(|(n, _, _)| n == number)
            .map(|(_, _, value)| *value)
    };

    let mut macros = Macros {
        kcal: macro_amount("208"),
        protein: macro_amount("203"),
        carbs: macro_amount("205"),
        fat: macro_amount("204"),
        fiber: macro_amount("291"),
    };
    let mut nutrients = usda_nutrients(amounts, defs);

    standardize(&mut macros, &mut nutrients, defs);

    let source_id = fdc_id.to_string();
    let name = if description.trim().is_empty() {
        source_id.clone()
    } else {
        description
    };

    ExternalIngredient {
        source: ExternalSource::Usda,
        source_id,
        name,
        brand: brand_owner.filter(|brand| !brand.trim().is_empty()),
        barcode: None,
        kcal: macros.kcal,
        protein: macros.protein,
        carbs: macros.carbs,
        fat: macros.fat,
        fiber: macros.fiber,
        serving_size,
        serving_unit: None,
        nutrients,
        imported_id: None,
    }
}

fn usda_nutrients(
    amounts: &[(String, Option<String>, f64)],
    defs: &NutrientDefinitions,
) -> Vec<ExternalNutrient> {
    amounts
        .iter()
        .filter(|(number, _, _)| !USDA_MACRO_NUMBERS.contains(&number.as_str()))
        .filter_map(|(number, unit_name, value)| {
            let def = defs.get(number)?;
            let from = unit_name.as_deref()?;
            let amount = convert_amount(*value, from, &def.default_unit)?;

            Some(ExternalNutrient {
                id: def.id.clone(),
                name: def.name.clone(),
                category: def.category.clone(),
                amount: round(amount),
                unit: def.default_unit.clone(),
            })
        })
        .collect()
}

fn off_macros(nutriments: &Json) -> Macros {
    Macros {
        kcal: nutriment(nutriments, "energy-kcal_100g")
            .or_else(|| nutriment(nutriments, "energy-kj_100g").map(kj_to_kcal)),
        protein: nutriment(nutriments, "proteins_100g"),
        carbs: nutriment(nutriments, "carbohydrates_100g"),
        fat: nutriment(nutriments, "fat_100g"),
        fiber: nutriment(nutriments, "fiber_100g"),
    }
}

fn off_nutrients(nutriments: &Json, defs: &NutrientDefinitions) -> Vec<ExternalNutrient> {
    OFF_NUTRIENTS
        .iter()
        .filter_map(|(key, id)| {
            let def = defs.get(*id)?;
            let grams = nutriment(nutriments, key)?;
            let amount = convert_amount(grams, "g", &def.default_unit)?;

            Some(ExternalNutrient {
                id: def.id.clone(),
                name: def.name.clone(),
                category: def.category.clone(),
                amount: round(amount),
                unit: def.default_unit.clone(),
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Nutrient catalogue
// ---------------------------------------------------------------------------

/// The nutrient catalogue never changes while the process runs, so it is read
/// once and reused by every provider request.
static NUTRIENT_DEFINITIONS: OnceCell<NutrientDefinitions> = OnceCell::const_new();

async fn nutrient_definitions(
    db: &DatabaseConnection,
) -> Result<&'static NutrientDefinitions, DbErr> {
    NUTRIENT_DEFINITIONS
        .get_or_try_init(|| async {
            let stmt = Statement::from_string(Postgres, sql::NUTRIENT_DEFINITIONS.to_owned());
            let definitions = NutrientDefinition::find_by_statement(stmt).all(db).await?;

            Ok::<_, DbErr>(
                definitions
                    .into_iter()
                    .map(|definition| (definition.id.clone(), definition))
                    .collect(),
            )
        })
        .await
}

fn kj_to_kcal(kilojoules: f64) -> f64 {
    kilojoules / 4.184
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn nutriment(nutriments: &Json, key: &str) -> Option<f64> {
    json_f64(nutriments.get(key)?)
}

fn json_f64(value: &Json) -> Option<f64> {
    match value {
        Json::Number(number) => number.as_f64(),
        Json::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn json_to_string(value: &Json) -> Option<String> {
    match value {
        Json::String(text) => Some(text.clone()),
        Json::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn brand_from_json(value: &Json) -> Option<String> {
    match value {
        Json::String(brand) => {
            let brand = brand.trim();
            (!brand.is_empty()).then(|| brand.to_string())
        }
        Json::Array(brands) => {
            let brands: Vec<&str> = brands
                .iter()
                .filter_map(Json::as_str)
                .map(str::trim)
                .filter(|brand| !brand.is_empty())
                .collect();

            (!brands.is_empty()).then(|| brands.join(", "))
        }
        _ => None,
    }
}

fn usda_configured() -> bool {
    usda_api_key().is_ok()
}

fn usda_api_key() -> Result<String, RemoteError> {
    std::env::var(USDA_API_KEY_ENV)
        .ok()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
        .ok_or_else(|| {
            RemoteError::Unavailable(format!(
                "USDA search requires the {USDA_API_KEY_ENV} environment variable"
            ))
        })
}

async fn json_body<T: for<'de> Deserialize<'de>>(
    response: reqwest::Response,
    provider: &str,
) -> Result<T, RemoteError> {
    let status = response.status();

    if !status.is_success() {
        return Err(RemoteError::Upstream(format!(
            "{provider} responded with {status}"
        )));
    }

    response.json::<T>().await.map_err(upstream)
}

fn upstream(error: reqwest::Error) -> RemoteError {
    RemoteError::Upstream(error.to_string())
}

// ---------------------------------------------------------------------------
// Persistence
// ---------------------------------------------------------------------------

/// Refreshes the planner statistics after a bulk import. `PRAGMA optimize` is
/// cheap when nothing changed; the pool's `optimize_on_close` only runs at
/// shutdown, which leaves statistics stale for the rest of the process.
async fn optimize_planner_stats(db: &DatabaseConnection) {
    let _ = db
        .execute_raw(Statement::from_string(
            Postgres,
            "ANALYZE ingredients".to_owned(),
        ))
        .await;
}

/// Keeps multi-row writes under SQLite's bind-variable limit.
const MAX_WRITE_PARAMS: usize = 900;

/// Local ids for every externally sourced record in the page, keyed by
/// (source, source id), in one query.
async fn find_imported_ids(
    db: &DatabaseConnection,
    items: &[ExternalIngredient],
) -> Result<HashMap<(String, String), i64>, DbErr> {
    let mut result = HashMap::new();
    if items.is_empty() {
        return Ok(result);
    }

    let mut clauses = Vec::with_capacity(items.len());
    let mut values = Vec::with_capacity(items.len() * 2);
    for (index, item) in items.iter().enumerate() {
        let source_param = index * 2 + 1;
        let id_param = index * 2 + 2;
        clauses.push(format!(
            "(source = ${source_param} AND source_id = ${id_param})"
        ));
        values.push(item.source.as_str().into());
        values.push(item.source_id.clone().into());
    }

    let sql = format!(
        "SELECT id, source, source_id FROM ingredients WHERE {}",
        clauses.join(" OR ")
    );
    for row in db
        .query_all_raw(Statement::from_sql_and_values(Postgres, sql, values))
        .await?
    {
        let id: i64 = row.try_get("", "id")?;
        let source: String = row.try_get("", "source")?;
        let source_id: String = row.try_get("", "source_id")?;
        result.insert((source, source_id), id);
    }

    Ok(result)
}

/// Writes a remote record as a local ingredient, its localized name and its
/// nutrient breakdown, all in one transaction.
async fn insert(db: &DatabaseConnection, item: &ExternalIngredient) -> Result<i64, DbErr> {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let txn = db.begin().await?;

    let inserted = txn
        .query_one_raw(Statement::from_sql_and_values(
            Postgres,
            sql::INSERT_INGREDIENT,
            [
                item.source.as_str().into(),
                item.source_id.clone().into(),
                Value::String(item.barcode.clone()),
                Value::String(item.brand.clone()),
                // Missing macros are stored as 0, never NULL, so every reader sees a
                // number.
                Value::Double(Some(item.kcal.unwrap_or(0.0))),
                Value::Double(Some(item.protein.unwrap_or(0.0))),
                Value::Double(Some(item.carbs.unwrap_or(0.0))),
                Value::Double(Some(item.fat.unwrap_or(0.0))),
                Value::Double(Some(item.fiber.unwrap_or(0.0))),
                Value::Double(item.serving_size),
                Value::String(item.serving_unit.clone()),
                now.clone().into(),
                now.clone().into(),
                now.clone().into(),
            ],
        ))
        .await?
        .ok_or_else(|| DbErr::Custom("INSERT ingredients did not return id".into()))?;

    let id: i64 = inserted.try_get("", "id")?;

    txn.execute_raw(Statement::from_sql_and_values(
        Postgres,
        sql::INSERT_INGREDIENT_LOCALE,
        [
            id.into(),
            item.source.as_str().into(),
            item.name.clone().into(),
        ],
    ))
    .await?;

    let rows_per_statement = MAX_WRITE_PARAMS / 6;
    for (chunk_index, chunk) in item.nutrients.chunks(rows_per_statement).enumerate() {
        let mut values = Vec::with_capacity(chunk.len() * 6);
        let mut tuples = Vec::with_capacity(chunk.len());

        for (offset, nutrient) in chunk.iter().enumerate() {
            let start = values.len() + 1;
            tuples.push(format!(
                "(${start}, ${}, ${}, ${}, ${}, ${})",
                start + 1,
                start + 2,
                start + 3,
                start + 4,
                start + 5
            ));
            values.push(
                format!(
                    "{}:{}:{}",
                    item.source.as_str(),
                    item.source_id,
                    nutrient.id
                )
                .into(),
            );
            values.push(((chunk_index * rows_per_statement + offset + 1) as i64).into());
            values.push(id.into());
            values.push(nutrient.id.clone().into());
            values.push(Value::Double(Some(nutrient.amount)));
            values.push(nutrient.unit.clone().into());
        }

        let sql = format!(
            "INSERT INTO ingredient_nutrients
                (source_record_id, sort_order, ingredient_id, nutrient_id, amount, unit)
             VALUES {}
             ON CONFLICT (source_record_id) DO UPDATE SET
                sort_order = EXCLUDED.sort_order,
                ingredient_id = EXCLUDED.ingredient_id,
                nutrient_id = EXCLUDED.nutrient_id,
                amount = EXCLUDED.amount,
                unit = EXCLUDED.unit",
            tuples.join(", ")
        );
        txn.execute_raw(Statement::from_sql_and_values(Postgres, sql, values))
            .await?;
    }

    txn.commit().await?;

    // Neighbour lists are ranked over every ingredient, so a new record can
    // change any of them.
    crate::services::similarity::invalidate_cache();

    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// USDA Foundation records report energy as Atwater factors 957/958, not
    /// the legacy 208 kcal number, so the macro columns are what derive it.
    #[test]
    fn derives_energy_for_usda_record_without_energy_kcal() {
        let defs = NutrientDefinitions::new();
        let amounts = vec![
            ("204".to_owned(), Some("G".to_owned()), 1.93),
            ("203".to_owned(), Some("G".to_owned()), 22.5),
            ("205".to_owned(), Some("G".to_owned()), 0.0),
            ("957".to_owned(), Some("KCAL".to_owned()), 106.0),
            ("958".to_owned(), Some("KCAL".to_owned()), 112.0),
        ];

        let item = usda_to_ingredient(
            2646170,
            "Chicken, breast, boneless, skinless, raw".to_owned(),
            None,
            None,
            &amounts,
            &defs,
        );

        assert_eq!(item.name, "Chicken, breast, boneless, skinless, raw");
        assert_eq!(
            (item.protein, item.carbs, item.fat),
            (Some(22.5), Some(0.0), Some(1.93))
        );
        assert_eq!(item.kcal, Some(22.5 * 4.0 + 1.93 * 9.0));
    }
}
