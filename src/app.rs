use std::{sync::Arc, time::Duration};

use crate::{
    database,
    i18n::{KeyedTranslation, LocalizedText, TranslationMode},
    services::{
        ingredients::{
            self, CreateIngredientRequest, FindIngredientFilter, IngredientDetailResponse,
            PaginatedIngredients, SortField, SortOrder, UpdateIngredientRequest,
            UpdateNutrientRequest,
        },
        remote::{
            self, BatchFoundIngredient, BatchLookupRequest, BatchLookupResponse, BatchMissStatus,
            BatchMissingReference, ExternalSource, MAX_BATCH_REFERENCES,
        },
        similarity::{self, SimilarResponse, SimilarityMode},
    },
};
use anyhow::Result;
use axum::{
    Json, Router,
    extract::{FromRequestParts, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use db_common::{
    auth::{self, AuthConfig},
    cache::{self, CacheConfig},
    error::ApiError,
    extract::{ApiJson, ApiQuery},
    http::{HealthResponse, database_health, with_request_trace},
    locale::{Locale, locale_middleware},
};
use reqwest::Client;
use scalar_api_reference::axum::router as scalar_router;
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde_json::json;
use tower_http::compression::CompressionLayer;

use utoipa::OpenApi;

pub struct AppState {
    pub db: DatabaseConnection,
    pub http: Client,
}

impl AppState {
    pub fn new(db: DatabaseConnection, http: Client) -> Self {
        Self { db, http }
    }
}

/// Requests slower than this are logged at `warn`, so latency regressions are
/// visible without a benchmark run.
/// Only users in this forward-auth group may mutate ingredients. The batch
/// lookup uses `POST` only because it carries a list, and it never edits an
/// ingredient by hand, so it stays open to readers like the search endpoints.
const AUTH: AuthConfig = AuthConfig::new("food-admin").allow_public_post(&["/ingredients/batch"]);

/// Only ingredient reads are cacheable; health and docs are not.
const CACHE: CacheConfig = CacheConfig::only(&["/ingredients"]);

/// Parses `/ingredients` query parameters, including bracket-style numeric
/// filters such as `?protein[ge]=10`, which serde's querystring format cannot
/// represent.
struct IngredientQuery(FindIngredientFilter);

impl<S> FromRequestParts<S> for IngredientQuery
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let query = parts.uri.query().unwrap_or_default();

        FindIngredientFilter::parse(query)
            .map(IngredientQuery)
            .map_err(|err| ApiError::bad_request().with_detail(err))
    }
}

#[utoipa::path(
    get,
    path = "/ingredients",
    operation_id = "ingredients.search",
    description = "Search ingredients, full text search or macro filtering.",
    tag = "Ingredients",
    params(
        ("search" = Option<String>, Query, description = "Free-form name search (prefix matched, accent and case insensitive) or a GTIN/EAN barcode"),
        ("brand" = Option<String>, Query, description = "Filter results to a specific brand (case-insensitive contains)"),
        ("page" = Option<i64>, Query, description = "1-based page number (default 1)"),
        ("limit" = Option<i64>, Query, description = "Page size (default 20, max 100)"),
        ("kcal[lte]" = Option<f64>, Query, description = "kcal per 100 g, at most this value (`kcal[le]` is accepted as an alias)"),
        ("kcal[eq]" = Option<f64>, Query, description = "kcal per 100 g, exactly this value"),
        ("kcal[gte]" = Option<f64>, Query, description = "kcal per 100 g, at least this value (`kcal[ge]` is accepted as an alias)"),
        ("protein[lte]" = Option<f64>, Query, description = "Protein per 100 g, at most this value (`protein[le]` is accepted as an alias)"),
        ("protein[eq]" = Option<f64>, Query, description = "Protein per 100 g, exactly this value"),
        ("protein[gte]" = Option<f64>, Query, description = "Protein per 100 g, at least this value (`protein[ge]` is accepted as an alias)"),
        ("carbs[lte]" = Option<f64>, Query, description = "Carbohydrates per 100 g, at most this value (`carbs[le]` is accepted as an alias)"),
        ("carbs[eq]" = Option<f64>, Query, description = "Carbohydrates per 100 g, exactly this value"),
        ("carbs[gte]" = Option<f64>, Query, description = "Carbohydrates per 100 g, at least this value (`carbs[ge]` is accepted as an alias)"),
        ("fat[lte]" = Option<f64>, Query, description = "Fat per 100 g, at most this value (`fat[le]` is accepted as an alias)"),
        ("fat[eq]" = Option<f64>, Query, description = "Fat per 100 g, exactly this value"),
        ("fat[gte]" = Option<f64>, Query, description = "Fat per 100 g, at least this value (`fat[ge]` is accepted as an alias)"),
        ("fiber[lte]" = Option<f64>, Query, description = "Fiber per 100 g, at most this value (`fiber[le]` is accepted as an alias)"),
        ("fiber[eq]" = Option<f64>, Query, description = "Fiber per 100 g, exactly this value"),
        ("fiber[gte]" = Option<f64>, Query, description = "Fiber per 100 g, at least this value (`fiber[ge]` is accepted as an alias)"),
        ("sort" = Option<SortField>, Query, description = "Order by kcal, protein, carbs, fat or fiber (default: relevance, or id for a plain listing)"),
        ("order" = Option<SortOrder>, Query, description = "Sort direction: asc (default) or desc"),
        ("translations" = Option<TranslationMode>, Query, description = "Set to `all` to embed every stored name in each ingredient"),
        ("Accept-Language" = Option<String>, Header, description = "Preferred locale: en, pt, es, fr (default en)"),
    ),
    responses(
        (status = 200, description = "Paginated ingredients ranked by search relevance; a barcode or search with no local match is fetched from the external catalogues and imported on the spot. kcal/protein/carbs/fat/fiber accept `[lte]` (`[le]`), `[eq]` and `[gte]` (`[ge]`) bounds", body = PaginatedIngredients),
        (status = 502, description = "The external provider failed"),
    ),
)]
#[axum::debug_handler]
async fn find_ingredients(
    State(state): State<Arc<AppState>>,
    locale: Locale,
    IngredientQuery(params): IngredientQuery,
) -> Result<Json<PaginatedIngredients>, ApiError> {
    if let Err(message) = params.validate_nutrients() {
        return Err(ApiError::bad_request().with_detail(message));
    }

    Ok(Json(
        remote::find_with_fallback(&state.db, &state.http, locale.as_str(), params).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/ingredients",
    operation_id = "ingredients.create",
    description = "Create custom ingredient.",
    tag = "Ingredients",
    request_body = CreateIngredientRequest,
    params(
        ("Accept-Language" = Option<String>, Header, description = "Default locale for the name: en, pt, es, fr (default en)"),
        ("Remote-Groups" = Option<String>, Header, description = "Forward-auth groups injected by the reverse proxy; requests without an admin group are rejected"),
    ),
    responses(
        (status = 201, description = "The custom ingredient was created; its id is returned in the Location header", body = IngredientDetailResponse),
        (status = 400, description = "The payload is invalid (empty name, negative macro, invalid barcode or locale)"),
        (status = 403, description = "The request did not come from an authorized user"),
        (status = 409, description = "An ingredient with that barcode already exists"),
    ),
)]
#[axum::debug_handler]
async fn create_ingredient(
    State(state): State<Arc<AppState>>,
    locale: Locale,
    ApiJson(payload): ApiJson<CreateIngredientRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let ingredient = ingredients::create(&state.db, locale.as_str(), payload).await?;
    let location = format!("/ingredients/{}", ingredient.id);

    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(ingredient),
    ))
}

#[utoipa::path(
    get,
    path = "/ingredients/{id}",
    operation_id = "ingredients.get",
    description = "Find ingredient by id, with its full nutrient breakdown.",
    tag = "Ingredients",
    params(
        ("id" = i64, Path, description = "Ingredient id"),
        ("Accept-Language" = Option<String>, Header, description = "Preferred locale: en, pt, es, fr (default en)"),
    ),
    responses(
        (status = 200, description = "A single ingredient with every known nutrient (0 when not reported)", body = IngredientDetailResponse),
        (status = 404, description = "Ingredient not found"),
    ),
)]
#[axum::debug_handler]
async fn get_ingredient(
    State(state): State<Arc<AppState>>,
    locale: Locale,
    Path(id): Path<i64>,
) -> Result<Json<IngredientDetailResponse>, ApiError> {
    ingredients::find_detail_by_id(&state.db, locale.as_str(), id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found().with_detail(format!("Ingredient {id} not found")))
}

#[utoipa::path(
    post,
    path = "/ingredients/batch",
    operation_id = "ingredients.batch",
    description = "Resolve up to 20 distinct catalogue references at once. A reference already imported answers from the database; a local miss is fetched from the provider and imported, so each food comes back with its local id.",
    tag = "Ingredients",
    request_body = BatchLookupRequest,
    params(
        ("Accept-Language" = Option<String>, Header, description = "Preferred locale: en, pt, es, fr (default en)"),
    ),
    responses(
        (status = 200, description = "Two lists: the references that resolved to a stored ingredient, and the ones that did not with their reason. Both keep the order sent", body = BatchLookupResponse),
        (status = 400, description = "The list is empty or carries more than 20 distinct references"),
    ),
)]
#[axum::debug_handler]
async fn lookup_ingredients(
    State(state): State<Arc<AppState>>,
    locale: Locale,
    ApiJson(payload): ApiJson<BatchLookupRequest>,
) -> Result<Json<BatchLookupResponse>, ApiError> {
    let references = remote::unique_references(payload.items);

    if references.is_empty() {
        return Err(ApiError::bad_request().with_detail("Send at least one reference"));
    }
    if references.len() > MAX_BATCH_REFERENCES {
        return Err(ApiError::bad_request().with_detail(format!(
            "A batch takes at most {MAX_BATCH_REFERENCES} distinct references, got {}",
            references.len()
        )));
    }

    Ok(Json(
        remote::lookup_batch(&state.db, &state.http, locale.as_str(), references).await,
    ))
}

/// Parameters for an exact provider lookup by source and provider id.
#[derive(Debug, Deserialize)]
pub struct SourceLookupParams {
    /// `openfoodfacts` with a barcode, or `usda` with an FDC id.
    pub source: ExternalSource,
    /// Barcode for Open Food Facts or FDC id for USDA.
    pub id: String,
}

#[utoipa::path(
    get,
    path = "/ingredients/lookup",
    operation_id = "ingredients.lookup",
    description = "Look up one specific open-food-facts product by its barcode or one usda item by its FDC id. A local hit answers directly; a local miss is fetched from the provider and imported.",
    tag = "Ingredients",
    params(
        ("source" = ExternalSource, Query, description = "Provider: openfoodfacts or usda"),
        ("id" = String, Query, description = "Barcode for openfoodfacts, FDC id for usda"),
        ("Accept-Language" = Option<String>, Header, description = "Preferred locale: en, pt, es, fr (default en)"),
    ),
    responses(
        (status = 200, description = "The matching ingredient with every known nutrient", body = IngredientDetailResponse),
        (status = 400, description = "The source or provider id is invalid"),
        (status = 404, description = "The provider has no item with that id"),
        (status = 502, description = "The external provider failed"),
    ),
)]
#[axum::debug_handler]
async fn lookup_ingredient_by_source(
    State(state): State<Arc<AppState>>,
    locale: Locale,
    ApiQuery(params): ApiQuery<SourceLookupParams>,
) -> Result<Json<IngredientDetailResponse>, ApiError> {
    let id = params.id.trim();
    if id.is_empty() {
        return Err(ApiError::bad_request().with_detail("Send a barcode or USDA FDC id in id"));
    }

    remote::lookup_one(&state.db, &state.http, locale.as_str(), params.source, id)
        .await?
        .map(Json)
        .ok_or_else(|| {
            ApiError::not_found().with_detail(format!(
                "No {} ingredient found for id {id}",
                params.source.as_str()
            ))
        })
}

#[utoipa::path(
    patch,
    path = "/ingredients/{id}",
    operation_id = "ingredients.update",
    description = "Update an ingredient's name, brand, barcode, macros or nutrient amounts.",
    tag = "Ingredients",
    request_body = UpdateIngredientRequest,
    params(
        ("id" = i64, Path, description = "Ingredient id"),
        ("Accept-Language" = Option<String>, Header, description = "Default locale for the returned name: en, pt, es, fr (default en)"),
        ("Remote-Groups" = Option<String>, Header, description = "Forward-auth groups injected by the reverse proxy; requests without an admin group are rejected"),
    ),
    responses(
        (status = 200, description = "The updated ingredient; omitted fields kept their value, `null` cleared brand/barcode or removed a nutrient amount", body = IngredientDetailResponse),
        (status = 400, description = "The payload is invalid (empty name, negative macro, invalid barcode, locale or nutrient id)"),
        (status = 403, description = "The request did not come from an authorized user"),
        (status = 404, description = "Ingredient not found"),
        (status = 409, description = "Another ingredient already has that barcode"),
    ),
)]
#[axum::debug_handler]
async fn update_ingredient(
    State(state): State<Arc<AppState>>,
    locale: Locale,
    Path(id): Path<i64>,
    ApiJson(payload): ApiJson<UpdateIngredientRequest>,
) -> Result<Json<IngredientDetailResponse>, ApiError> {
    Ok(Json(
        ingredients::update(&state.db, locale.as_str(), id, payload).await?,
    ))
}

#[utoipa::path(
    delete,
    path = "/ingredients/{id}",
    operation_id = "ingredients.delete",
    description = "Delete an ingredient, its localized names and its nutrient amounts.",
    tag = "Ingredients",
    params(
        ("id" = i64, Path, description = "Ingredient id"),
        ("Remote-Groups" = Option<String>, Header, description = "Forward-auth groups injected by the reverse proxy; requests without an admin group are rejected"),
    ),
    responses(
        (status = 204, description = "The ingredient was deleted"),
        (status = 403, description = "The request did not come from an authorized user"),
        (status = 404, description = "Ingredient not found"),
    ),
)]
#[axum::debug_handler]
async fn delete_ingredient(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    if ingredients::delete(&state.db, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found().with_detail(format!("Ingredient {id} not found")))
    }
}

#[utoipa::path(
    get,
    path = "/ingredients/{id}/similar",
    operation_id = "ingredients.similar",
    description = "Find similar ingredients to the selected one, via ratio or totals.",
    tag = "Ingredients",
    params(
        ("id" = i64, Path, description = "Reference ingredient id"),
        ("page" = Option<i64>, Query, description = "1-based page number (default 1)"),
        ("limit" = Option<i64>, Query, description = "Page size (default 20, max 100)"),
        ("mode" = Option<SimilarityMode>, Query, description = "ratio: macro share of calories (default); total: absolute kcal/protein/carbs/fat"),
        ("generic" = Option<bool>, Query, description = "Only rank USDA (generic) foods, excluding branded and custom records"),
        ("Accept-Language" = Option<String>, Header, description = "Preferred locale: en, pt, es, fr (default en)"),
    ),
    responses(
        (status = 200, description = "Ingredients ranked by nutritional similarity in the requested mode", body = SimilarResponse),
        (status = 404, description = "Reference ingredient not found"),
    ),
)]
#[axum::debug_handler]
async fn similar_ingredients(
    State(state): State<Arc<AppState>>,
    locale: Locale,
    Path(id): Path<i64>,
    ApiQuery(params): ApiQuery<SimilarParams>,
) -> Result<Json<SimilarResponse>, ApiError> {
    ingredients::get_by_id(&state.db, id)
        .await?
        .ok_or_else(|| ApiError::not_found().with_detail(format!("Ingredient {id} not found")))?;

    Ok(Json(
        similarity::find_similar(
            &state.db,
            id,
            locale.as_str(),
            params.mode.unwrap_or_default(),
            params.generic.unwrap_or(false),
            params.page.unwrap_or(1),
            params.limit.unwrap_or(20),
        )
        .await?,
    ))
}

#[derive(Deserialize)]
pub struct SimilarParams {
    pub page: Option<i64>,
    pub limit: Option<i64>,
    pub mode: Option<SimilarityMode>,
    pub generic: Option<bool>,
}

/// Liveness probe that also proves the database answers a query.
#[utoipa::path(
    get,
    path = "/health",
    operation_id = "health.check",
    description = "Liveness and database readiness.",
    tag = "Health",
    responses(
        (status = 200, description = "The API is up and the database answers", body = HealthResponse),
        (status = 503, description = "The database is unavailable", body = HealthResponse),
    ),
)]
async fn health(State(state): State<Arc<AppState>>) -> Response {
    database_health(&state.db).await
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Food DB API",
        version = env!("CARGO_PKG_VERSION"),
        description = "Localized ingredient search backed by SQLite FTS5."
    ),
    paths(
        find_ingredients,
        create_ingredient,
        get_ingredient,
        update_ingredient,
        delete_ingredient,
        similar_ingredients,
        lookup_ingredient_by_source,
        lookup_ingredients,
        health
    ),
    components(schemas(
        SimilarityMode,
        CreateIngredientRequest,
        UpdateIngredientRequest,
        UpdateNutrientRequest,
        SortField,
        SortOrder,
        LocalizedText,
        KeyedTranslation,
        TranslationMode,
        BatchLookupRequest,
        BatchLookupResponse,
        BatchFoundIngredient,
        BatchMissingReference,
        BatchMissStatus
    )),
)]
struct ApiDoc;

/// Serves the generated OpenAPI schema.
async fn openapi() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

/// Sends the API index to the Scalar reference.
async fn docs_redirect() -> Redirect {
    Redirect::permanent("/docs")
}

pub async fn run() -> Result<()> {
    // `food-db --openapi` prints the schema and exits before any database or
    // network setup. The release workflow uses this to publish openapi.json.
    if std::env::args().skip(1).any(|arg| arg == "--openapi") {
        println!("{}", ApiDoc::openapi().to_pretty_json()?);
        return Ok(());
    }

    db_common::logging::init("food_db");

    let db = database::connect().await?;
    db_common::database::spawn_analyze_if_needed(db.clone());

    // Open Food Facts asks for a descriptive user agent; USDA only needs the
    // API key it gets from the environment per request. Providers are
    // language-aware, so default their requests to English.
    let mut default_headers = HeaderMap::new();
    default_headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("en"));

    let http = Client::builder()
        .user_agent(concat!("food-db/", env!("CARGO_PKG_VERSION")))
        .default_headers(default_headers)
        .timeout(Duration::from_secs(15))
        .build()?;

    let state = Arc::new(AppState::new(db, http));

    let app = router(state);

    db_common::server::serve(app, 8082).await?;

    Ok(())
}

/// Builds the HTTP router with its middleware stack.
pub fn router(state: Arc<AppState>) -> Router {
    let router = Router::new()
        .route("/", get(docs_redirect))
        .route("/health", get(health))
        .route("/openapi.json", get(openapi))
        .route(
            "/ingredients",
            get(find_ingredients).post(create_ingredient),
        )
        .route("/ingredients/batch", post(lookup_ingredients))
        .route("/ingredients/lookup", get(lookup_ingredient_by_source))
        .route(
            "/ingredients/{id}",
            get(get_ingredient)
                .patch(update_ingredient)
                .delete(delete_ingredient),
        )
        .route("/ingredients/{id}/similar", get(similar_ingredients))
        // Behind the forward-auth proxy every write must come from an admin.
        .layer(axum::middleware::from_fn(auth::require_admin(AUTH)));

    with_request_trace(router)
        .layer(axum::middleware::from_fn(cache::cache_headers(CACHE)))
        // Outermost, so every response is compressed and gets `Vary`.
        .layer(CompressionLayer::new())
        // Outermost of the API layers: every rejection, including the auth
        // guard's, is translated with the request locale.
        .layer(axum::middleware::from_fn(locale_middleware))
        .with_state(state)
        .merge(scalar_router(
            "/docs",
            &json!({
                "url": "/openapi.json",
                "theme": "purple",
                "showOperationId": true,
                "telemetry": false,
                "expandAllModelSections": true,
                "defaultOpenAllTags": true,
                "showDeveloperTools": "never"
            }),
        ))
}
