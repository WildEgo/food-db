//! On-demand access to external food catalogues.
//!
//! Two providers are supported: Open Food Facts (barcode-addressed products)
//! and USDA FoodData Central (FDC ids). Remote records are normalized into the
//! same shape the local API uses and imported into `nutrition.db`, so search
//! results always carry a local ingredient id.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use reqwest::{Client, StatusCode};
use sea_orm::{
    ConnectionTrait, DatabaseBackend::Sqlite, DatabaseConnection, DbErr, FromQueryResult,
    Statement, TransactionTrait, Value,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use thiserror::Error;
use tokio::sync::OnceCell;
use tracing::{debug, warn};

use crate::{
    services::ingredients::{
        self, FindIngredientFilter, IngredientDetailResponse, PaginatedIngredients,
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

/// Off nutrient keys whose values Open Food Facts reports in grams per 100 g,
/// mapped to the nutrient ids used by this database.
const OFF_NUTRIENTS: &[(&str, &str)] = &[
    ("saturated-fat_100g", "606"),
    ("trans-fat_100g", "605"),
    ("cholesterol_100g", "601"),
    ("sodium_100g", "307"),
    ("sugars_100g", "269"),
    ("added-sugars_100g", "539"),
    ("salt_100g", "10307"),
    ("calcium_100g", "301"),
    ("iron_100g", "303"),
    ("potassium_100g", "306"),
    ("vitamin-a_100g", "320"),
    ("vitamin-c_100g", "401"),
    ("vitamin-d_100g", "328"),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize)]
pub struct ExternalNutrient {
    pub id: String,
    pub name: String,
    pub category: String,
    pub amount: f64,
    pub unit: String,
}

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

            Ok(ImportedResults {
                items: vec![ingredient],
            })
        }
        ProviderQuery::Search { query, page, limit } => {
            let (items, _total) = search_providers(db, client, &query, page, limit).await?;

            let mut results = Vec::with_capacity(items.len());

            for item in &items {
                results.push(import_item(db, locale, item).await?);
            }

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
    let key = query.cache_key(locale);

    if !claim_refresh(&key) {
        return;
    }

    let db = db.clone();
    let client = client.clone();
    let locale = locale.to_string();
    let label = query.label();

    tokio::spawn(async move {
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

    for item in &mut items {
        item.imported_id = find_imported_id(db, item.source, &item.source_id).await?;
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
}

async fn local_ingredient(
    db: &DatabaseConnection,
    locale: &str,
    source: ExternalSource,
    source_id: &str,
) -> Result<Option<ExternalIngredient>, DbErr> {
    let stmt = Statement::from_sql_and_values(
        Sqlite,
        sql::INGREDIENT_BY_SOURCE,
        [locale.into(), source.as_str().into(), source_id.into()],
    );

    let Some(local) = LocalIngredient::find_by_statement(stmt).one(db).await? else {
        return Ok(None);
    };

    let stmt = Statement::from_sql_and_values(Sqlite, sql::INGREDIENT_NUTRIENTS, [local.id.into()]);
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
}

#[derive(Debug, Deserialize)]
struct OffProductResponse {
    status: Option<i64>,
    product: Option<OffProduct>,
}

#[derive(Debug, Deserialize)]
struct OffSearchResponse {
    #[serde(default)]
    hits: Vec<OffProduct>,
    count: Option<i64>,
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
            ("fields", "code,product_name,brands,nutriments".to_string()),
        ])
        .send()
        .await
        .map_err(upstream)?;

    let body: OffSearchResponse = json_body(response, "Open Food Facts").await?;

    let results = body
        .hits
        .into_iter()
        .map(|product| off_to_ingredient(product, defs))
        .collect();

    Ok((results, body.count))
}

async fn lookup_openfoodfacts(
    client: &Client,
    defs: &NutrientDefinitions,
    code: &str,
) -> Result<Option<ExternalIngredient>, RemoteError> {
    let url = OFF_PRODUCT_URL.replace("{code}", code);
    let response = client
        .get(url)
        .query(&[("fields", "code,product_name,brands,nutriments")])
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

    Ok(body.product.map(|product| off_to_ingredient(product, defs)))
}

fn off_to_ingredient(product: OffProduct, defs: &NutrientDefinitions) -> ExternalIngredient {
    let code = product.code.unwrap_or_default();
    let name = product
        .product_name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| code.clone());

    let macros = off_macros(&product.nutriments);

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
        nutrients: off_nutrients(&product.nutriments, defs),
        imported_id: None,
    }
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
        &amounts,
        defs,
    )))
}

/// USDA nutrient amounts are keyed by nutrient number; units come from the
/// local catalogue, which is also what decides which nutrients are kept.
fn usda_to_ingredient(
    fdc_id: i64,
    description: String,
    brand_owner: Option<String>,
    amounts: &[(String, Option<String>, f64)],
    defs: &NutrientDefinitions,
) -> ExternalIngredient {
    let macro_amount = |number: &str| {
        amounts
            .iter()
            .find(|(n, _, _)| n == number)
            .map(|(_, _, value)| *value)
    };

    let macros = fill_missing_kcal(Macros {
        kcal: macro_amount("208"),
        protein: macro_amount("203"),
        carbs: macro_amount("205"),
        fat: macro_amount("204"),
        fiber: macro_amount("291"),
    });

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
        nutrients: usda_nutrients(amounts, defs),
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
    fill_missing_kcal(Macros {
        kcal: nutriment(nutriments, "energy-kcal_100g")
            .or_else(|| nutriment(nutriments, "energy-kj_100g").map(kj_to_kcal)),
        protein: nutriment(nutriments, "proteins_100g"),
        carbs: nutriment(nutriments, "carbohydrates_100g"),
        fat: nutriment(nutriments, "fat_100g"),
        fiber: nutriment(nutriments, "fiber_100g"),
    })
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
// Nutrient catalogue and unit conversion
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, FromQueryResult)]
struct NutrientDefinition {
    id: String,
    name: String,
    category: String,
    default_unit: String,
}

type NutrientDefinitions = HashMap<String, NutrientDefinition>;

/// The nutrient catalogue never changes while the process runs, so it is read
/// once and reused by every provider request.
static NUTRIENT_DEFINITIONS: OnceCell<NutrientDefinitions> = OnceCell::const_new();

async fn nutrient_definitions(
    db: &DatabaseConnection,
) -> Result<&'static NutrientDefinitions, DbErr> {
    NUTRIENT_DEFINITIONS
        .get_or_try_init(|| async {
            let stmt = Statement::from_string(Sqlite, sql::NUTRIENT_DEFINITIONS.to_owned());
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

/// Grams per unit, used to convert provider amounts into the unit the local
/// catalogue stores for that nutrient.
fn grams_per_unit(unit: &str) -> Option<f64> {
    // Providers are inconsistent about case (USDA sends "UG", the catalogue
    // stores "µg"), so compare lowercased.
    match unit.trim().to_lowercase().as_str() {
        "g" | "gram" | "grams" => Some(1.0),
        "mg" | "milligram" | "milligrams" => Some(1e-3),
        "µg" | "μg" | "ug" | "mcg" | "microgram" | "micrograms" => Some(1e-6),
        _ => None,
    }
}

fn convert_amount(value: f64, from: &str, to: &str) -> Option<f64> {
    match (grams_per_unit(from), grams_per_unit(to)) {
        (Some(from), Some(to)) => Some(value * from / to),
        // Units that are not masses (IU, kcal, ...) only pass through unchanged.
        _ if from.trim().eq_ignore_ascii_case(to.trim()) => Some(value),
        _ => None,
    }
}

fn round(value: f64) -> f64 {
    (value * 1_000_000.0).round() / 1_000_000.0
}

fn kj_to_kcal(kilojoules: f64) -> f64 {
    kilojoules / 4.184
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Macros {
    kcal: Option<f64>,
    protein: Option<f64>,
    carbs: Option<f64>,
    fat: Option<f64>,
    fiber: Option<f64>,
}

/// Providers frequently omit energy; derive it with Atwater factors when the
/// three macros are known.
fn fill_missing_kcal(mut macros: Macros) -> Macros {
    if macros.kcal.is_none() {
        if let (Some(protein), Some(carbs), Some(fat)) = (macros.protein, macros.carbs, macros.fat)
        {
            macros.kcal = Some(protein * 4.0 + carbs * 4.0 + fat * 9.0);
        }
    }

    macros
}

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

async fn find_imported_id(
    db: &DatabaseConnection,
    source: ExternalSource,
    source_id: &str,
) -> Result<Option<i64>, DbErr> {
    let stmt = Statement::from_sql_and_values(
        Sqlite,
        sql::INGREDIENT_ID_BY_SOURCE,
        [source.as_str().into(), source_id.into()],
    );

    Ok(db
        .query_one_raw(stmt)
        .await?
        .and_then(|row| row.try_get("", "id").ok()))
}

/// Writes a remote record as a local ingredient, its localized name and its
/// nutrient breakdown, all in one transaction.
async fn insert(db: &DatabaseConnection, item: &ExternalIngredient) -> Result<i64, DbErr> {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let txn = db.begin().await?;

    txn.execute_raw(Statement::from_sql_and_values(
        Sqlite,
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
            now.clone().into(),
            now.clone().into(),
            now.clone().into(),
        ],
    ))
    .await?;

    let id: i64 = txn
        .query_one_raw(Statement::from_string(
            Sqlite,
            "SELECT last_insert_rowid() AS id".to_owned(),
        ))
        .await?
        .and_then(|row| row.try_get("", "id").ok())
        .ok_or_else(|| DbErr::RecordNotFound("last_insert_rowid".into()))?;

    txn.execute_raw(Statement::from_sql_and_values(
        Sqlite,
        sql::INSERT_INGREDIENT_LOCALE,
        [
            id.into(),
            item.source.as_str().into(),
            item.name.clone().into(),
        ],
    ))
    .await?;

    for (index, nutrient) in item.nutrients.iter().enumerate() {
        let record_id = format!(
            "{}:{}:{}",
            item.source.as_str(),
            item.source_id,
            nutrient.id
        );

        txn.execute_raw(Statement::from_sql_and_values(
            Sqlite,
            sql::INSERT_INGREDIENT_NUTRIENT,
            [
                record_id.into(),
                ((index + 1) as i64).into(),
                id.into(),
                nutrient.id.clone().into(),
                Value::Double(Some(nutrient.amount)),
                nutrient.unit.clone().into(),
            ],
        ))
        .await?;
    }

    txn.commit().await?;

    // Neighbour lists are ranked over every ingredient, so a new record can
    // change any of them.
    crate::services::similarity::invalidate_cache();

    Ok(id)
}
