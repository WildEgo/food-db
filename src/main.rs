use std::{sync::Arc, time::Duration};

use anyhow::Result;
use axum::{
    Json, Router,
    extract::{FromRequest, FromRequestParts, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header, request::Parts},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use food_db::{
    database, logging,
    middlewares::{
        auth,
        cache::cache_headers,
        locale::{Locale, locale_middleware},
    },
    services::{
        ingredients::{
            self, CreateIngredientError, CreateIngredientRequest, FindIngredientFilter,
            IngredientDetailResponse, PaginatedIngredients, SortField, SortOrder,
            UpdateIngredientError, UpdateIngredientRequest, UpdateNutrientRequest,
        },
        remote::{self, RemoteError},
        similarity::{self, SimilarResponse, SimilarityMode},
    },
};
use reqwest::Client;
use scalar_api_reference::axum::router;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use tower_http::{
    compression::CompressionLayer,
    trace::{DefaultMakeSpan, DefaultOnFailure, TraceLayer},
};
use tracing::{Level, Span, debug, error, info, warn};
use utoipa::{OpenApi, ToSchema};

struct AppState {
    db: DatabaseConnection,
    http: Client,
}

#[derive(Debug)]
enum AppError {
    NotFound(String),
    BadRequest(String),
    Conflict(String),
    BadGateway(String),
    ServiceUnavailable(String),
    Internal(String),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, msg),
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            AppError::Conflict(msg) => (StatusCode::CONFLICT, msg),
            AppError::BadGateway(msg) => (StatusCode::BAD_GATEWAY, msg),
            AppError::ServiceUnavailable(msg) => (StatusCode::SERVICE_UNAVAILABLE, msg),
            AppError::Internal(msg) => {
                error!(error = %msg, "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong".into(),
                )
            }
        };

        (status, Json(serde_json::json!({ "error": message }))).into_response()
    }
}

/// Requests slower than this are logged at `warn`, so latency regressions are
/// visible without a benchmark run.
const SLOW_REQUEST: Duration = Duration::from_millis(100);

/// `Query<T>` that rejects with the API's JSON error envelope instead of
/// axum's plain-text body, so invalid parameters look like every other error.
struct ApiQuery<T>(T);

impl<T, S> FromRequestParts<S> for ApiQuery<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Query(value) = Query::<T>::from_request_parts(parts, state)
            .await
            .map_err(|err| AppError::BadRequest(err.body_text()))?;

        Ok(ApiQuery(value))
    }
}

/// `Json<T>` that rejects with the API's JSON error envelope instead of axum's
/// plain-text body, so a malformed payload looks like every other error.
struct ApiJson<T>(T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let Json(value) = Json::<T>::from_request(req, state)
            .await
            .map_err(|err| AppError::BadRequest(err.body_text()))?;

        Ok(ApiJson(value))
    }
}

/// Parses `/ingredients` query parameters, including bracket-style numeric
/// filters such as `?protein[ge]=10`, which serde's querystring format cannot
/// represent.
struct IngredientQuery(FindIngredientFilter);

impl<S> FromRequestParts<S> for IngredientQuery
where
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let query = parts.uri.query().unwrap_or_default();

        FindIngredientFilter::parse(query)
            .map(IngredientQuery)
            .map_err(AppError::BadRequest)
    }
}

impl From<CreateIngredientError> for AppError {
    fn from(err: CreateIngredientError) -> Self {
        match err {
            CreateIngredientError::Invalid(msg) => AppError::BadRequest(msg),
            CreateIngredientError::BarcodeExists(msg) => AppError::Conflict(msg),
            CreateIngredientError::Db(err) => err.into(),
        }
    }
}

impl From<UpdateIngredientError> for AppError {
    fn from(err: UpdateIngredientError) -> Self {
        match err {
            UpdateIngredientError::Invalid(msg) => AppError::BadRequest(msg),
            UpdateIngredientError::NotFound(msg) => AppError::NotFound(msg),
            UpdateIngredientError::BarcodeExists(msg) => AppError::Conflict(msg),
            UpdateIngredientError::Db(err) => err.into(),
        }
    }
}

impl From<RemoteError> for AppError {
    fn from(err: RemoteError) -> Self {
        match err {
            RemoteError::NotFound(msg) => AppError::NotFound(msg),
            RemoteError::BadRequest(msg) => AppError::BadRequest(msg),
            RemoteError::Unavailable(msg) => AppError::ServiceUnavailable(msg),
            RemoteError::Upstream(msg) => AppError::BadGateway(msg),
            RemoteError::Db(err) => err.into(),
        }
    }
}

impl From<sea_orm::error::DbErr> for AppError {
    fn from(err: sea_orm::error::DbErr) -> Self {
        match err {
            sea_orm::error::DbErr::RecordNotFound(_e) => {
                AppError::NotFound("Resource not found".into())
            }
            _ => AppError::Internal(err.to_string()),
        }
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
) -> Result<Json<PaginatedIngredients>, AppError> {
    if let Err(message) = params.validate_nutrients() {
        return Err(AppError::BadRequest(message));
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
        ("Remote-Groups" = Option<String>, Header, description = "Forward-auth groups injected by the reverse proxy; must contain `food-admin`"),
    ),
    responses(
        (status = 201, description = "The custom ingredient was created; its id is returned in the Location header", body = IngredientDetailResponse),
        (status = 400, description = "The payload is invalid (empty name, negative macro, invalid barcode or locale)"),
        (status = 403, description = "The `Remote-Groups` header does not contain `food-admin`"),
        (status = 409, description = "An ingredient with that barcode already exists"),
    ),
)]
#[axum::debug_handler]
async fn create_ingredient(
    State(state): State<Arc<AppState>>,
    locale: Locale,
    ApiJson(payload): ApiJson<CreateIngredientRequest>,
) -> Result<impl IntoResponse, AppError> {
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
) -> Result<Json<IngredientDetailResponse>, AppError> {
    ingredients::find_detail_by_id(&state.db, locale.as_str(), id)
        .await?
        .map(Json)
        .ok_or_else(|| AppError::NotFound(format!("Ingredient {id} not found")))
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
        ("Remote-Groups" = Option<String>, Header, description = "Forward-auth groups injected by the reverse proxy; must contain `food-admin`"),
    ),
    responses(
        (status = 200, description = "The updated ingredient; omitted fields kept their value, `null` cleared brand/barcode or removed a nutrient amount", body = IngredientDetailResponse),
        (status = 400, description = "The payload is invalid (empty name, negative macro, invalid barcode, locale or nutrient id)"),
        (status = 403, description = "The `Remote-Groups` header does not contain `food-admin`"),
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
) -> Result<Json<IngredientDetailResponse>, AppError> {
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
        ("Remote-Groups" = Option<String>, Header, description = "Forward-auth groups injected by the reverse proxy; must contain `food-admin`"),
    ),
    responses(
        (status = 204, description = "The ingredient was deleted"),
        (status = 403, description = "The `Remote-Groups` header does not contain `food-admin`"),
        (status = 404, description = "Ingredient not found"),
    ),
)]
#[axum::debug_handler]
async fn delete_ingredient(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    if ingredients::delete(&state.db, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound(format!("Ingredient {id} not found")))
    }
}

#[utoipa::path(
    get,
    path = "/ingredients/{id}/similar",
    operation_id = "ingredients.similar",
    description = "Find similar ingredients to the selected one, via ratio or totals.",
    tag = "Ingredients",
    params(
        ("id" = i32, Path, description = "Reference ingredient id"),
        ("page" = Option<i64>, Query, description = "1-based page number (default 1)"),
        ("limit" = Option<i64>, Query, description = "Page size (default 20, max 100)"),
        ("mode" = Option<SimilarityMode>, Query, description = "ratio: macro share of calories (default); total: absolute kcal/protein/carbs/fat"),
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
    Path(id): Path<i32>,
    ApiQuery(params): ApiQuery<SimilarParams>,
) -> Result<Json<SimilarResponse>, AppError> {
    ingredients::get_by_id(&state.db, id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Ingredient {id} not found")))?;

    Ok(Json(
        similarity::find_similar(
            &state.db,
            id,
            locale.as_str(),
            params.mode.unwrap_or_default(),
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
}

#[derive(Debug, Serialize, ToSchema)]
struct HealthResponse {
    status: &'static str,
    database: &'static str,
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
    let statement = Statement::from_string(DatabaseBackend::Sqlite, "SELECT 1".to_owned());

    match state.db.query_one_raw(statement).await {
        Ok(_) => (
            StatusCode::OK,
            Json(HealthResponse {
                status: "ok",
                database: "ok",
            }),
        )
            .into_response(),
        Err(err) => {
            error!(error = %err, "health check failed");

            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(HealthResponse {
                    status: "degraded",
                    database: "down",
                }),
            )
                .into_response()
        }
    }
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
        health
    ),
    components(schemas(
        SimilarityMode,
        CreateIngredientRequest,
        UpdateIngredientRequest,
        UpdateNutrientRequest,
        SortField,
        SortOrder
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

#[tokio::main]
async fn main() -> Result<()> {
    // `food-db --openapi` prints the schema and exits before any database or
    // network setup. The release workflow uses this to publish openapi.json.
    if std::env::args().skip(1).any(|arg| arg == "--openapi") {
        println!("{}", ApiDoc::openapi().to_pretty_json()?);
        return Ok(());
    }

    logging::init();

    let db = database::connect().await?;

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

    let state = Arc::new(AppState { db, http });

    let app = Router::new()
        .route("/", get(docs_redirect))
        .route("/health", get(health))
        .route("/openapi.json", get(openapi))
        .route(
            "/ingredients",
            get(find_ingredients).post(create_ingredient),
        )
        .route(
            "/ingredients/{id}",
            get(get_ingredient)
                .patch(update_ingredient)
                .delete(delete_ingredient),
        )
        .route("/ingredients/{id}/similar", get(similar_ingredients))
        .layer(axum::middleware::from_fn(locale_middleware))
        // Behind the forward-auth proxy every write must come from an admin.
        .layer(axum::middleware::from_fn(auth::require_admin))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(DefaultMakeSpan::new().include_headers(false))
                .on_response(|response: &Response, latency: Duration, _span: &Span| {
                    let status = response.status();
                    let latency_ms = latency.as_millis();

                    if latency >= SLOW_REQUEST {
                        warn!(%status, latency_ms, "slow request");
                    } else {
                        debug!(%status, latency_ms, "request finished");
                    }
                })
                .on_failure(DefaultOnFailure::new().level(Level::WARN)),
        )
        .layer(axum::middleware::from_fn(cache_headers))
        // Outermost, so every response is compressed and gets `Vary`.
        .layer(CompressionLayer::new())
        .with_state(state)
        .merge(router(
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
        ));

    let listener = tokio::net::TcpListener::bind("0.0.0.0:8082").await.unwrap();
    info!(address = "http://0.0.0.0:8082", "listening");
    axum::serve(listener, app).await?;

    Ok(())
}
