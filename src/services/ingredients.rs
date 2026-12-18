use std::collections::{BTreeMap, HashMap};

use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseBackend::Postgres,
    DatabaseConnection, DbErr, EntityTrait, FromQueryResult, QueryFilter, Statement,
    TransactionTrait, Value,
};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;

use crate::{
    entities::{ingredients, nutrients},
    i18n::{LocalizedText, TranslationMode},
    services::nutrition::{NutrientCategory, NutrientId, NutrientUnit},
    sql,
    utils::{clean_food_barcode, fts_query},
};

pub async fn get_by_id(
    db: &DatabaseConnection,
    id: i64,
) -> Result<Option<ingredients::Model>, DbErr> {
    ingredients::Entity::find_by_id(id).one(db).await
}

#[derive(Debug, Clone, Serialize, FromQueryResult, ToSchema)]
pub struct FindIngredientResponse {
    pub id: i64,
    pub name: String,
    pub brand: Option<String>,
    pub barcode: Option<String>,
    pub kcal: f64,
    pub protein: f64,
    pub carbs: f64,
    pub fat: f64,
    pub fiber: f64,
    /// Grams in one serving, when the provider reports one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serving_size: Option<f64>,
    /// Name of one serving, e.g. "pill" or "scoop"; one unit weighs
    /// `serving_size` grams.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serving_unit: Option<String>,
    /// Present only for similarity results; omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub similarity_distance: Option<f64>,
    /// Every stored name by locale, present only with `?translations=all`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translations: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, FromQueryResult, ToSchema)]
pub struct NutrientAmount {
    /// Descriptive nutrient key, one of [`NutrientId`].
    #[serde(serialize_with = "crate::services::nutrition::serialize_nutrient_id")]
    #[schema(value_type = NutrientId)]
    pub id: String,
    pub name: String,
    /// One of [`NutrientCategory`].
    #[schema(value_type = NutrientCategory)]
    pub category: String,
    pub amount: f64,
    /// One of [`NutrientUnit`].
    #[schema(value_type = NutrientUnit)]
    pub unit: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct IngredientDetailResponse {
    pub id: i64,
    pub name: String,
    pub brand: Option<String>,
    pub barcode: Option<String>,
    pub kcal: f64,
    pub protein: f64,
    pub carbs: f64,
    pub fat: f64,
    pub fiber: f64,
    /// Grams in one serving, when the provider reports one.
    pub serving_size: Option<f64>,
    /// Name of one serving, e.g. "pill" or "scoop"; one unit weighs
    /// `serving_size` grams.
    pub serving_unit: Option<String>,
    /// Full nutrient breakdown for this ingredient, ordered by category and
    /// name. Every known nutrient is listed; amounts the ingredient does not
    /// report are 0.
    pub nutrients: Vec<NutrientAmount>,
}

#[derive(Debug, FromQueryResult)]
struct IngredientNutrientRow {
    ingredient_id: i64,
    id: String,
    name: String,
    category: String,
    amount: f64,
    unit: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PaginationMeta {
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
    pub total_pages: i64,
}

impl PaginationMeta {
    /// `per_page` must already be clamped to at least 1.
    pub fn new(total: i64, page: i64, per_page: i64) -> Self {
        let total_pages = (total + per_page - 1) / per_page;

        Self {
            total,
            page,
            per_page,
            total_pages,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PaginatedIngredients {
    pub data: Vec<FindIngredientResponse>,
    pub pagination: PaginationMeta,
}

/// Row shape of the single-pass search query: the page columns plus the
/// matching total, so pagination metadata needs no second query.
#[derive(Debug, FromQueryResult)]
struct IngredientRow {
    id: i64,
    name: String,
    brand: Option<String>,
    barcode: Option<String>,
    kcal: f64,
    protein: f64,
    carbs: f64,
    fat: f64,
    fiber: f64,
    serving_size: Option<f64>,
    serving_unit: Option<String>,
    similarity_distance: Option<f64>,
    total: i64,
}

impl From<IngredientRow> for FindIngredientResponse {
    fn from(row: IngredientRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            brand: row.brand,
            barcode: row.barcode,
            kcal: row.kcal,
            protein: row.protein,
            carbs: row.carbs,
            fat: row.fat,
            fiber: row.fiber,
            serving_size: row.serving_size,
            serving_unit: row.serving_unit,
            similarity_distance: row.similarity_distance,
            translations: None,
        }
    }
}

impl From<IngredientDetailResponse> for FindIngredientResponse {
    fn from(detail: IngredientDetailResponse) -> Self {
        Self {
            id: detail.id,
            name: detail.name,
            brand: detail.brand,
            barcode: detail.barcode,
            kcal: detail.kcal,
            protein: detail.protein,
            carbs: detail.carbs,
            fat: detail.fat,
            fiber: detail.fiber,
            serving_size: detail.serving_size,
            serving_unit: detail.serving_unit,
            similarity_distance: None,
            translations: None,
        }
    }
}

impl PaginatedIngredients {
    pub fn new(data: Vec<FindIngredientResponse>, total: i64, page: i64, per_page: i64) -> Self {
        Self {
            data,
            pagination: PaginationMeta::new(total, page, per_page),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FindIngredientFilter {
    /// Free-form name search (prefix matched, accent and case insensitive) or
    /// a GTIN/EAN barcode.
    pub search: Option<String>,
    /// Filter results to a specific brand (case-insensitive contains).
    pub brand: Option<String>,
    /// 1-based page number (defaults to 1).
    pub page: Option<i64>,
    /// Page size (defaults to 20, capped at 100).
    pub limit: Option<i64>,

    /// Numeric bounds for kcal per 100 g.
    pub kcal: RangeFilter,
    /// Numeric bounds for protein per 100 g.
    pub protein: RangeFilter,
    /// Numeric bounds for carbohydrates per 100 g.
    pub carbs: RangeFilter,
    /// Numeric bounds for fat per 100 g.
    pub fat: RangeFilter,
    /// Numeric bounds for fiber per 100 g.
    pub fiber: RangeFilter,

    /// Field to order results by, instead of the default ranking.
    pub sort: Option<SortField>,
    /// Direction of [`Self::sort`]; ascending when omitted.
    pub order: Option<SortOrder>,
    /// Set to `all` to embed every stored name in each result.
    pub translations: Option<TranslationMode>,
}

/// One numeric filter group, written as `protein[gte]=10` in the query string.
/// The short `le`/`ge` spellings are still accepted as aliases.
#[derive(Debug, Clone, Copy, Default)]
pub struct RangeFilter {
    pub lte: Option<f64>,
    pub eq: Option<f64>,
    pub gte: Option<f64>,
}

/// Fields `/ingredients` can be sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SortField {
    Kcal,
    Protein,
    Carbs,
    Fat,
    Fiber,
}

impl SortField {
    fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "kcal" => Ok(Self::Kcal),
            "protein" => Ok(Self::Protein),
            "carbs" => Ok(Self::Carbs),
            "fat" => Ok(Self::Fat),
            "fiber" => Ok(Self::Fiber),
            other => Err(format!(
                "sort: unsupported field \"{other}\", expected kcal, protein, carbs, fat or fiber"
            )),
        }
    }

    /// Column expression used inside the page queries, safe to splice into SQL
    /// because it only ever comes from this fixed set.
    fn expression(self) -> &'static str {
        match self {
            Self::Kcal => "COALESCE(i.kcal, 0.0)",
            Self::Protein => "COALESCE(i.protein, 0.0)",
            Self::Carbs => "COALESCE(i.carbs, 0.0)",
            Self::Fat => "COALESCE(i.fat, 0.0)",
            Self::Fiber => "COALESCE(i.fiber, 0.0)",
        }
    }
}

/// Direction for a [`SortField`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SortOrder {
    #[default]
    Asc,
    Desc,
}

impl SortOrder {
    fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "asc" => Ok(Self::Asc),
            "desc" => Ok(Self::Desc),
            other => Err(format!(
                "order: unsupported direction \"{other}\", expected asc or desc"
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

/// One bound per numeric filter, in the order the `.sql` files bind them.
const NUTRIENT_FILTERS: usize = 15;

impl FindIngredientFilter {
    /// Parses `/ingredients` query parameters. Numeric bounds use bracket
    /// notation, e.g. `?protein[gte]=10&kcal[lte]=200`; unknown plain
    /// parameters are ignored, but a malformed filter is an error.
    pub fn parse(query: &str) -> Result<Self, String> {
        let mut filter = Self::default();

        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            let key = key.as_ref();

            match key {
                "search" => filter.search = Some(value.into_owned()),
                "brand" => filter.brand = Some(value.into_owned()),
                "page" => filter.page = Some(parse_integer("page", &value)?),
                "limit" => filter.limit = Some(parse_integer("limit", &value)?),
                "sort" => filter.sort = Some(SortField::parse(&value)?),
                "order" => filter.order = Some(SortOrder::parse(&value)?),
                "translations" => {
                    let value = value.trim().to_ascii_lowercase();
                    if value != "all" {
                        return Err(format!(
                            "translations: unsupported value \"{value}\", expected all"
                        ));
                    }
                    filter.translations = Some(TranslationMode::All);
                }
                _ => filter.apply_numeric_filter(key, &value)?,
            }
        }

        Ok(filter)
    }

    /// `protein[gte]=10` -> `filter.protein.gte = 10.0`.
    fn apply_numeric_filter(&mut self, key: &str, value: &str) -> Result<(), String> {
        let Some((field, rest)) = key.split_once('[') else {
            return Ok(());
        };

        let op = rest
            .strip_suffix(']')
            .ok_or_else(|| format!("malformed filter \"{key}\""))?;

        let range = match field {
            "kcal" => &mut self.kcal,
            "protein" => &mut self.protein,
            "carbs" => &mut self.carbs,
            "fat" => &mut self.fat,
            "fiber" => &mut self.fiber,
            _ => return Err(format!("unknown filter field \"{field}\"")),
        };

        let number: f64 = value
            .parse()
            .map_err(|_| format!("{key}: invalid float literal"))?;

        match op {
            "lte" | "le" => range.lte = Some(number),
            "eq" => range.eq = Some(number),
            "gte" | "ge" => range.gte = Some(number),
            _ => return Err(format!("unknown filter operator \"{op}\" in \"{key}\"")),
        }

        Ok(())
    }

    /// `ORDER BY` body for a page query. `default` is the ranking used when the
    /// caller asked for no sort, so a text search stays relevance-ordered.
    fn order_clause(&self, default: &str) -> String {
        match (self.sort, self.order.unwrap_or_default()) {
            (Some(field), order) => {
                format!("{} {}, i.id ASC", field.expression(), order.as_str())
            }
            // Without a sort field the default ranking stands, except that an
            // explicit descending order reverses the id tie-break.
            (None, SortOrder::Asc) => default.to_owned(),
            (None, SortOrder::Desc) => "i.id DESC".to_owned(),
        }
    }

    /// Bind values for the numeric filter block: kcal, protein, carbs, fat,
    /// fiber, each `lte`, `eq`, `gte`.
    fn nutrient_values(&self) -> Vec<Value> {
        let values: Vec<Value> = [
            self.kcal.lte,
            self.kcal.eq,
            self.kcal.gte,
            self.protein.lte,
            self.protein.eq,
            self.protein.gte,
            self.carbs.lte,
            self.carbs.eq,
            self.carbs.gte,
            self.fat.lte,
            self.fat.eq,
            self.fat.gte,
            self.fiber.lte,
            self.fiber.eq,
            self.fiber.gte,
        ]
        .into_iter()
        .map(Value::Double)
        .collect();

        debug_assert_eq!(values.len(), NUTRIENT_FILTERS);

        values
    }

    /// Rejects bounds that cannot describe a nutrient amount, so a typo returns
    /// `400` instead of an inexplicably empty page.
    pub fn validate_nutrients(&self) -> Result<(), String> {
        let bounds = [
            ("kcal[lte]", self.kcal.lte),
            ("kcal[eq]", self.kcal.eq),
            ("kcal[gte]", self.kcal.gte),
            ("protein[lte]", self.protein.lte),
            ("protein[eq]", self.protein.eq),
            ("protein[gte]", self.protein.gte),
            ("carbs[lte]", self.carbs.lte),
            ("carbs[eq]", self.carbs.eq),
            ("carbs[gte]", self.carbs.gte),
            ("fat[lte]", self.fat.lte),
            ("fat[eq]", self.fat.eq),
            ("fat[gte]", self.fat.gte),
            ("fiber[lte]", self.fiber.lte),
            ("fiber[eq]", self.fiber.eq),
            ("fiber[gte]", self.fiber.gte),
        ];

        for (name, value) in bounds {
            if value.is_some_and(|value| !value.is_finite() || value < 0.0) {
                return Err(format!("{name} must be a finite, non-negative number"));
            }
        }

        Ok(())
    }
}

/// Fetch a single ingredient by id, with the name preferred by `locale`.
pub async fn find_by_id(
    db: &DatabaseConnection,
    locale: &str,
    id: i64,
) -> Result<Option<FindIngredientResponse>, DbErr> {
    let stmt =
        Statement::from_sql_and_values(Postgres, sql::INGREDIENT_BY_ID, [locale.into(), id.into()]);
    FindIngredientResponse::find_by_statement(stmt)
        .one(db)
        .await
}

/// Fetch a single ingredient together with its full nutrient breakdown.
pub async fn find_detail_by_id(
    db: &DatabaseConnection,
    locale: &str,
    id: i64,
) -> Result<Option<IngredientDetailResponse>, DbErr> {
    let Some(base) = find_by_id(db, locale, id).await? else {
        return Ok(None);
    };

    let stmt = Statement::from_sql_and_values(Postgres, sql::ALL_INGREDIENT_NUTRIENTS, [id.into()]);
    let nutrients = NutrientAmount::find_by_statement(stmt).all(db).await?;

    Ok(Some(IngredientDetailResponse {
        id: base.id,
        name: base.name,
        brand: base.brand,
        barcode: base.barcode,
        kcal: base.kcal,
        protein: base.protein,
        carbs: base.carbs,
        fat: base.fat,
        fiber: base.fiber,
        serving_size: base.serving_size,
        serving_unit: base.serving_unit,
        nutrients,
    }))
}

/// Fetch many ingredients, each with its full nutrient breakdown, in two
/// queries. Used when a provider page is imported, instead of reading every
/// record back one at a time.
pub async fn find_details_by_ids(
    db: &DatabaseConnection,
    locale: &str,
    ids: &[i64],
) -> Result<HashMap<i64, IngredientDetailResponse>, DbErr> {
    let mut result = HashMap::new();
    if ids.is_empty() {
        return Ok(result);
    }

    let placeholders = (2..=ids.len() + 1)
        .map(|index| format!("${index}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut values = Vec::with_capacity(ids.len() + 1);
    values.push(Value::from(locale));
    values.extend(ids.iter().map(|id| Value::from(*id)));
    let sql = sql::INGREDIENTS_BY_IDS.replace("/*IDS*/", &placeholders);

    let bases = FindIngredientResponse::find_by_statement(Statement::from_sql_and_values(
        Postgres, sql, values,
    ))
    .all(db)
    .await?;

    let placeholders = (1..=ids.len())
        .map(|index| format!("${index}"))
        .collect::<Vec<_>>()
        .join(", ");
    let values = ids.iter().map(|id| Value::from(*id)).collect::<Vec<_>>();
    let sql = sql::ALL_INGREDIENT_NUTRIENTS_FOR_IDS.replace("/*IDS*/", &placeholders);

    let mut nutrients: HashMap<i64, Vec<NutrientAmount>> = HashMap::new();
    for row in IngredientNutrientRow::find_by_statement(Statement::from_sql_and_values(
        Postgres, sql, values,
    ))
    .all(db)
    .await?
    {
        nutrients
            .entry(row.ingredient_id)
            .or_default()
            .push(NutrientAmount {
                id: row.id,
                name: row.name,
                category: row.category,
                amount: row.amount,
                unit: row.unit,
            });
    }

    for base in bases {
        let nutrients = nutrients.remove(&base.id).unwrap_or_default();
        result.insert(
            base.id,
            IngredientDetailResponse {
                id: base.id,
                name: base.name,
                brand: base.brand,
                barcode: base.barcode,
                kcal: base.kcal,
                protein: base.protein,
                carbs: base.carbs,
                fat: base.fat,
                fiber: base.fiber,
                serving_size: base.serving_size,
                serving_unit: base.serving_unit,
                nutrients,
            },
        );
    }

    Ok(result)
}

async fn insert_ingredient_locales<C: ConnectionTrait>(
    conn: &C,
    ingredient_id: i64,
    names: &[(String, String)],
) -> Result<(), DbErr> {
    for chunk in names.chunks(MAX_WRITE_PARAMS / 3) {
        let mut values = Vec::with_capacity(chunk.len() * 3);
        let mut tuples = Vec::with_capacity(chunk.len());

        for (locale, name) in chunk {
            let start = values.len() + 1;
            tuples.push(format!("(${start}, ${}, ${})", start + 1, start + 2));
            values.push(ingredient_id.into());
            values.push(locale.as_str().into());
            values.push(name.as_str().into());
        }

        let sql = format!(
            "INSERT INTO ingredient_locales (ingredient_id, locale, name) VALUES {}",
            tuples.join(", ")
        );
        conn.execute_raw(Statement::from_sql_and_values(Postgres, sql, values))
            .await?;
    }
    Ok(())
}

async fn upsert_ingredient_locales<C: ConnectionTrait>(
    conn: &C,
    ingredient_id: i64,
    names: &[(String, String)],
) -> Result<(), DbErr> {
    for chunk in names.chunks(MAX_WRITE_PARAMS / 3) {
        let mut values = Vec::with_capacity(chunk.len() * 3);
        let mut tuples = Vec::with_capacity(chunk.len());

        for (locale, name) in chunk {
            let start = values.len() + 1;
            tuples.push(format!("(${start}, ${}, ${})", start + 1, start + 2));
            values.push(ingredient_id.into());
            values.push(locale.as_str().into());
            values.push(name.as_str().into());
        }

        let sql = format!(
            "INSERT INTO ingredient_locales (ingredient_id, locale, name)
             VALUES {}
             ON CONFLICT(ingredient_id, locale) DO UPDATE SET name = excluded.name",
            tuples.join(", ")
        );
        conn.execute_raw(Statement::from_sql_and_values(Postgres, sql, values))
            .await?;
    }
    Ok(())
}

async fn delete_ingredient_nutrients<C: ConnectionTrait>(
    conn: &C,
    ingredient_id: i64,
    nutrient_ids: &[String],
) -> Result<(), DbErr> {
    for chunk in nutrient_ids.chunks(MAX_WRITE_PARAMS - 1) {
        let placeholders = (2..=chunk.len() + 1)
            .map(|index| format!("${index}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut values = Vec::with_capacity(chunk.len() + 1);
        values.push(Value::from(ingredient_id));
        values.extend(chunk.iter().map(|id| Value::from(id.as_str())));

        let sql = format!(
            "DELETE FROM ingredient_nutrients
             WHERE ingredient_id = $1 AND nutrient_id IN ({placeholders})"
        );
        conn.execute_raw(Statement::from_sql_and_values(Postgres, sql, values))
            .await?;
    }
    Ok(())
}

async fn insert_api_nutrients<C: ConnectionTrait>(
    conn: &C,
    ingredient_id: i64,
    rows: &[(String, f64, String, i64)],
) -> Result<(), DbErr> {
    for chunk in rows.chunks(MAX_WRITE_PARAMS / 6) {
        let mut values = Vec::with_capacity(chunk.len() * 6);
        let mut tuples = Vec::with_capacity(chunk.len());

        for (nutrient_id, amount, unit, sort_order) in chunk {
            let start = values.len() + 1;
            tuples.push(format!(
                "(${start}, ${}, ${}, ${}, ${}, ${})",
                start + 1,
                start + 2,
                start + 3,
                start + 4,
                start + 5
            ));
            values.push(format!("api:{ingredient_id}:{nutrient_id}").into());
            values.push((*sort_order).into());
            values.push(ingredient_id.into());
            values.push(nutrient_id.as_str().into());
            values.push(Value::Double(Some(*amount)));
            values.push(unit.as_str().into());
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
        conn.execute_raw(Statement::from_sql_and_values(Postgres, sql, values))
            .await?;
    }
    Ok(())
}

/// Runs a `SELECT COUNT(*) AS total` query.
async fn count_rows(db: &DatabaseConnection, sql: &str, values: Vec<Value>) -> Result<i64, DbErr> {
    let stmt = Statement::from_sql_and_values(Postgres, sql, values);
    let row = db.query_one_raw(stmt).await?;

    Ok(row
        .as_ref()
        .map(|r| r.try_get("", "total").unwrap_or(0))
        .unwrap_or(0))
}

/// Bind parameter for an optional brand filter; `NULL` disables the filter,
/// so one embedded query serves both the filtered and unfiltered case.
fn brand_param(brand: &Option<String>) -> Value {
    Value::String(brand.as_ref().map(|brand| format!("%{}%", brand)))
}

pub async fn find(
    db: &DatabaseConnection,
    locale: &str,
    filters: FindIngredientFilter,
) -> Result<PaginatedIngredients, DbErr> {
    let search = filters
        .search
        .as_deref()
        .map(str::trim)
        .filter(|search| !search.is_empty())
        .map(str::to_string);
    let brand_filter = filters
        .brand
        .as_deref()
        .map(str::trim)
        .filter(|brand| !brand.is_empty())
        .map(str::to_string);

    let page = filters.page.unwrap_or(1).max(1);
    let per_page = filters.limit.unwrap_or(20).clamp(1, 100);
    let offset = (page - 1) * per_page;
    let brand = brand_param(&brand_filter);
    let nutrient_values = filters.nutrient_values();

    // Barcodes keep their exact-match lookup.
    if let Some(barcode) = search.as_deref().and_then(|s| clean_food_barcode(s, true)) {
        let mut count_values: Vec<Value> = vec![barcode.clone().into(), brand.clone()];
        count_values.extend(nutrient_values.iter().cloned());
        let total = count_rows(db, sql::INGREDIENTS_BARCODE_COUNT, count_values).await?;

        let mut values: Vec<Value> = vec![
            locale.into(),
            barcode.into(),
            brand,
            per_page.into(),
            offset.into(),
        ];
        values.extend(nutrient_values.iter().cloned());
        let stmt = Statement::from_sql_and_values(
            Postgres,
            sql::INGREDIENTS_BARCODE.replace("/*ORDER_BY*/", &filters.order_clause("i.id ASC")),
            values,
        );
        let mut rows = FindIngredientResponse::find_by_statement(stmt)
            .all(db)
            .await?;
        if filters.translations.is_some() {
            attach_names(db, &mut rows).await?;
        }

        return Ok(PaginatedIngredients::new(rows, total, page, per_page));
    }

    // Name and brand hits come from FTS indexes, and each page query reports
    // its own total, so a search or listing is a single ranked pass.
    let (total, rows) = match search.as_deref().and_then(fts_query) {
        Some(expression) => {
            let mut values: Vec<Value> = vec![
                expression.clone().into(),
                locale.into(),
                brand.clone(),
                per_page.into(),
                offset.into(),
            ];
            values.extend(nutrient_values.iter().cloned());
            let stmt = Statement::from_sql_and_values(
                Postgres,
                sql::INGREDIENTS_SEARCH.replace(
                    "/*ORDER_BY*/",
                    &filters.order_clause("m.score ASC, i.id ASC"),
                ),
                values,
            );
            let rows = IngredientRow::find_by_statement(stmt).all(db).await?;

            // A page past the end returns no rows and therefore no total.
            let total = match rows.first() {
                Some(row) => row.total,
                None if page > 1 => {
                    let mut count_values: Vec<Value> = vec![expression.into(), brand];
                    count_values.extend(nutrient_values.iter().cloned());

                    count_rows(db, sql::INGREDIENTS_SEARCH_COUNT, count_values).await?
                }
                None => 0,
            };

            (total, rows.into_iter().map(Into::into).collect())
        }
        None => {
            // A plain count is much cheaper than ranking every row just to learn
            // the total, so the listing keeps its own count query.
            let mut count_values: Vec<Value> = vec![brand.clone()];
            count_values.extend(nutrient_values.iter().cloned());
            let total = count_rows(db, sql::INGREDIENTS_LIST_COUNT, count_values).await?;

            let mut values: Vec<Value> = vec![locale.into(), brand, per_page.into(), offset.into()];
            values.extend(nutrient_values.iter().cloned());
            let stmt = Statement::from_sql_and_values(
                Postgres,
                sql::INGREDIENTS_LIST.replace("/*ORDER_BY*/", &filters.order_clause("i.id ASC")),
                values,
            );
            let rows = FindIngredientResponse::find_by_statement(stmt)
                .all(db)
                .await?;

            (total, rows)
        }
    };

    let mut rows = rows;
    if filters.translations.is_some() {
        attach_names(db, &mut rows).await?;
    }

    Ok(PaginatedIngredients::new(rows, total, page, per_page))
}

/// Embeds every stored name of the listed ingredients.
async fn attach_names(
    db: &DatabaseConnection,
    rows: &mut [FindIngredientResponse],
) -> Result<(), DbErr> {
    let ids = rows.iter().map(|row| row.id).collect::<Vec<_>>();
    if ids.is_empty() {
        return Ok(());
    }

    let placeholders = (1..=ids.len())
        .map(|index| format!("${index}"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT ingredient_id, locale, name FROM ingredient_locales \
         WHERE ingredient_id IN ({placeholders})"
    );
    let values = ids.iter().map(|id| Value::from(*id)).collect::<Vec<_>>();

    let mut translations: BTreeMap<i64, BTreeMap<String, String>> = BTreeMap::new();
    for row in db
        .query_all_raw(Statement::from_sql_and_values(Postgres, sql, values))
        .await?
    {
        let id: i64 = row.try_get("", "ingredient_id")?;
        let locale: String = row.try_get("", "locale")?;
        let name: String = row.try_get("", "name")?;
        translations.entry(id).or_default().insert(locale, name);
    }

    for row in rows {
        row.translations = translations.remove(&row.id);
    }

    Ok(())
}

/// Source tag for ingredients created through the API instead of a provider.
const CUSTOM_SOURCE: &str = "custom";

const MAX_NAME_CHARS: usize = 200;
const MAX_BRAND_CHARS: usize = 200;
const MAX_SERVING_UNIT_CHARS: usize = 32;

/// Keeps multi-row writes under SQLite's bind-variable limit.
const MAX_WRITE_PARAMS: usize = 900;

/// Payload for `POST /ingredients`. Every nutrient value is per 100 g and
/// optional; omitted (or `null`) values are stored as `0`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateIngredientRequest {
    /// Localized ingredient name, e.g. "Oat cookies". A plain string is stored
    /// in the request language; use `{"i18n_key": "pt", "translation": "…"}`
    /// to target another locale.
    pub name: LocalizedText,
    /// Brand or producer.
    pub brand: Option<String>,
    /// GTIN-8/12/13/14 barcode; the check digit is validated and 12-digit
    /// codes are stored in their 13-digit form.
    pub barcode: Option<String>,
    /// Energy per 100 g, in kcal.
    pub kcal: Option<f64>,
    /// Protein per 100 g, in grams.
    pub protein: Option<f64>,
    /// Carbohydrates per 100 g, in grams.
    pub carbs: Option<f64>,
    /// Fat per 100 g, in grams.
    pub fat: Option<f64>,
    /// Fiber per 100 g, in grams.
    pub fiber: Option<f64>,
    /// Weight of one serving, in grams.
    pub serving_size: Option<f64>,
    /// Name of one serving, e.g. "pill" or "scoop". One unit weighs
    /// `serving_size` grams, so to log a supplement whose label values are per
    /// pill, submit the label values as the per-100 g values with
    /// `serving_unit: "pill"` and `serving_size: 100`.
    pub serving_unit: Option<String>,
}

#[derive(Debug)]
pub enum CreateIngredientError {
    Invalid(String),
    BarcodeExists(String),
    Db(DbErr),
}

impl From<DbErr> for CreateIngredientError {
    fn from(err: DbErr) -> Self {
        CreateIngredientError::Db(err)
    }
}

/// Creates a user-defined ingredient under an ad-hoc name, with no provider
/// record behind it. Returns the stored ingredient in the same shape as
/// `GET /ingredients/{id}`.
pub async fn create(
    db: &DatabaseConnection,
    default_locale: &str,
    payload: CreateIngredientRequest,
) -> Result<IngredientDetailResponse, CreateIngredientError> {
    let names = payload
        .name
        .resolve_all(default_locale)
        .map_err(CreateIngredientError::Invalid)?
        .into_iter()
        .map(|(locale, text)| {
            let name = text.trim().to_owned();
            if name.is_empty() {
                return Err(CreateIngredientError::Invalid(
                    "name must not be empty".into(),
                ));
            }
            if name.chars().count() > MAX_NAME_CHARS {
                return Err(CreateIngredientError::Invalid(format!(
                    "name must be at most {MAX_NAME_CHARS} characters"
                )));
            }
            Ok((locale, name))
        })
        .collect::<Result<Vec<_>, CreateIngredientError>>()?;
    let locale = names
        .first()
        .map(|(locale, _)| locale.clone())
        .unwrap_or_else(|| default_locale.to_owned());

    let brand = trim_optional(payload.brand);
    if brand
        .as_ref()
        .is_some_and(|brand| brand.chars().count() > MAX_BRAND_CHARS)
    {
        return Err(CreateIngredientError::Invalid(format!(
            "brand must be at most {MAX_BRAND_CHARS} characters"
        )));
    }

    for (field, value) in [
        ("kcal", payload.kcal),
        ("protein", payload.protein),
        ("carbs", payload.carbs),
        ("fat", payload.fat),
        ("fiber", payload.fiber),
    ] {
        if value.is_some_and(|value| !value.is_finite() || value < 0.0) {
            return Err(CreateIngredientError::Invalid(format!(
                "{field} must be a finite, non-negative number"
            )));
        }
    }

    if payload
        .serving_size
        .is_some_and(|size| !size.is_finite() || size <= 0.0)
    {
        return Err(CreateIngredientError::Invalid(
            "serving_size must be a finite, positive number of grams".into(),
        ));
    }

    let serving_unit = trim_optional(payload.serving_unit);
    if serving_unit
        .as_ref()
        .is_some_and(|unit| unit.chars().count() > MAX_SERVING_UNIT_CHARS)
    {
        return Err(CreateIngredientError::Invalid(format!(
            "serving_unit must be at most {MAX_SERVING_UNIT_CHARS} characters"
        )));
    }

    if serving_unit.is_some() && payload.serving_size.is_none() {
        return Err(CreateIngredientError::Invalid(
            "serving_unit requires serving_size, the number of grams in one unit".into(),
        ));
    }

    let barcode = match trim_optional(payload.barcode) {
        Some(raw) => Some(clean_food_barcode(&raw, true).ok_or_else(|| {
            CreateIngredientError::Invalid(format!(
                "barcode \"{raw}\" is not a valid GTIN-8/12/13/14"
            ))
        })?),
        None => None,
    };

    if let Some(barcode) = &barcode
        && barcode_exists(db, barcode).await?
    {
        return Err(CreateIngredientError::BarcodeExists(format!(
            "an ingredient with barcode {barcode} already exists"
        )));
    }

    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let txn = db.begin().await?;

    let ingredient = ingredients::ActiveModel {
        source: Set(Some(CUSTOM_SOURCE.to_owned())),
        source_id: Set(None),
        barcode: Set(barcode),
        brand: Set(brand),
        // Macros are always stored, so an unknown amount reads back as 0
        // instead of `NULL`.
        kcal: Set(Some(payload.kcal.unwrap_or(0.0))),
        protein: Set(Some(payload.protein.unwrap_or(0.0))),
        carbs: Set(Some(payload.carbs.unwrap_or(0.0))),
        fat: Set(Some(payload.fat.unwrap_or(0.0))),
        fiber: Set(Some(payload.fiber.unwrap_or(0.0))),
        serving_size: Set(payload.serving_size),
        serving_unit: Set(serving_unit),
        last_sync_at: Set(None),
        created_at: Set(now.clone()),
        updated_at: Set(now),
        ..Default::default()
    }
    .insert(&txn)
    .await?;

    insert_ingredient_locales(&txn, ingredient.id, &names).await?;

    txn.commit().await?;

    // A new ingredient changes the neighbour lists of every other ingredient.
    crate::services::similarity::invalidate_cache();

    find_detail_by_id(db, &locale, ingredient.id)
        .await?
        .ok_or_else(|| {
            CreateIngredientError::Db(DbErr::RecordNotFound(format!(
                "ingredient {} after insert",
                ingredient.id
            )))
        })
}

/// Payload for `PATCH /ingredients/{id}`. Every field is optional: omitted
/// fields keep their current value, while `null` clears `brand`/`barcode` and
/// removes a nutrient amount.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct UpdateIngredientRequest {
    /// New localized name. Only the row for its locale is changed; other
    /// translations are left alone. A plain string targets the request
    /// language, the object form targets `i18n_key`.
    #[serde(default)]
    pub name: Option<LocalizedText>,
    /// New brand; `null` or an empty string clears it.
    #[serde(default, deserialize_with = "deserialize_some")]
    #[schema(value_type = Option<String>)]
    pub brand: Option<Option<String>>,
    /// New GTIN-8/12/13/14 barcode; `null` or an empty string clears it.
    #[serde(default, deserialize_with = "deserialize_some")]
    #[schema(value_type = Option<String>)]
    pub barcode: Option<Option<String>>,
    /// Energy per 100 g, in kcal.
    pub kcal: Option<f64>,
    /// Protein per 100 g, in grams.
    pub protein: Option<f64>,
    /// Carbohydrates per 100 g, in grams.
    pub carbs: Option<f64>,
    /// Fat per 100 g, in grams.
    pub fat: Option<f64>,
    /// Fiber per 100 g, in grams.
    pub fiber: Option<f64>,
    /// Weight of one serving, in grams; `null` clears it.
    #[serde(default, deserialize_with = "deserialize_some")]
    #[schema(value_type = Option<f64>)]
    pub serving_size: Option<Option<f64>>,
    /// Name of one serving, e.g. "pill" or "scoop"; `null` or an empty string
    /// clears it. One unit weighs `serving_size` grams, so setting a unit on an
    /// ingredient without a serving weight is an error.
    #[serde(default, deserialize_with = "deserialize_some")]
    #[schema(value_type = Option<String>)]
    pub serving_unit: Option<Option<String>>,
    /// Nutrient amounts to set, or to remove by sending `"amount": null`.
    pub nutrients: Option<Vec<UpdateNutrientRequest>>,
}

/// One nutrient amount in an update payload.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateNutrientRequest {
    /// Descriptive nutrient key, as returned in an ingredient's `nutrients`
    /// list; one of [`NutrientId`]. The legacy numeric id is still accepted.
    #[schema(value_type = NutrientId)]
    pub id: String,
    /// New amount; `null` removes the nutrient from the ingredient. Omitting
    /// the field entirely is an error.
    #[serde(deserialize_with = "deserialize_some")]
    #[schema(value_type = Option<f64>)]
    pub amount: Option<Option<f64>>,
    /// Unit of the amount, defaults to the nutrient's default unit; one of
    /// [`NutrientUnit`].
    #[schema(value_type = Option<NutrientUnit>)]
    pub unit: Option<String>,
}

#[derive(Debug)]
pub enum UpdateIngredientError {
    Invalid(String),
    NotFound(String),
    BarcodeExists(String),
    Db(DbErr),
}

impl From<DbErr> for UpdateIngredientError {
    fn from(err: DbErr) -> Self {
        UpdateIngredientError::Db(err)
    }
}

/// Treats a present field as `Some(value)` even when it is `null`, so updates
/// can tell "leave unchanged" (absent) from "clear" (`null`).
fn deserialize_some<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

const MAX_UNIT_CHARS: usize = 32;

/// Applies a partial update to an ingredient: names, brand, barcode, macros and
/// individual nutrient amounts. Returns the ingredient in the same shape as
/// `GET /ingredients/{id}`, named in the updated locale when a name was set.
pub async fn update(
    db: &DatabaseConnection,
    default_locale: &str,
    id: i64,
    payload: UpdateIngredientRequest,
) -> Result<IngredientDetailResponse, UpdateIngredientError> {
    let existing = ingredients::Entity::find_by_id(id)
        .one(db)
        .await?
        .ok_or_else(|| UpdateIngredientError::NotFound(format!("Ingredient {id} not found")))?;

    let names = match payload.name.as_ref() {
        Some(value) => value
            .resolve_all(default_locale)
            .map_err(UpdateIngredientError::Invalid)?
            .into_iter()
            .map(|(locale, text)| {
                let name = text.trim();
                if name.is_empty() {
                    return Err(UpdateIngredientError::Invalid(
                        "name must not be empty".into(),
                    ));
                }
                if name.chars().count() > MAX_NAME_CHARS {
                    return Err(UpdateIngredientError::Invalid(format!(
                        "name must be at most {MAX_NAME_CHARS} characters"
                    )));
                }
                Ok((locale, name.to_owned()))
            })
            .collect::<Result<Vec<_>, UpdateIngredientError>>()?,
        None => Vec::new(),
    };

    let brand = payload.brand.map(trim_optional);
    if brand
        .as_ref()
        .and_then(|brand| brand.as_ref())
        .is_some_and(|brand| brand.chars().count() > MAX_BRAND_CHARS)
    {
        return Err(UpdateIngredientError::Invalid(format!(
            "brand must be at most {MAX_BRAND_CHARS} characters"
        )));
    }

    let barcode_provided = payload.barcode.is_some();
    let barcode = match payload.barcode {
        Some(barcode) => match trim_optional(barcode) {
            Some(raw) => Some(clean_food_barcode(&raw, true).ok_or_else(|| {
                UpdateIngredientError::Invalid(format!(
                    "barcode \"{raw}\" is not a valid GTIN-8/12/13/14"
                ))
            })?),
            None => None,
        },
        None => None,
    };

    if barcode_provided
        && barcode != existing.barcode
        && let Some(barcode) = &barcode
        && barcode_taken_by_other(db, barcode, id).await?
    {
        return Err(UpdateIngredientError::BarcodeExists(format!(
            "an ingredient with barcode {barcode} already exists"
        )));
    }

    for (field, value) in [
        ("kcal", payload.kcal),
        ("protein", payload.protein),
        ("carbs", payload.carbs),
        ("fat", payload.fat),
        ("fiber", payload.fiber),
    ] {
        if value.is_some_and(|value| !value.is_finite() || value < 0.0) {
            return Err(UpdateIngredientError::Invalid(format!(
                "{field} must be a finite, non-negative number"
            )));
        }
    }

    if payload
        .serving_size
        .is_some_and(|size| size.is_some_and(|size| !size.is_finite() || size <= 0.0))
    {
        return Err(UpdateIngredientError::Invalid(
            "serving_size must be a finite, positive number of grams".into(),
        ));
    }

    let serving_unit = payload.serving_unit.map(trim_optional);

    if serving_unit
        .as_ref()
        .and_then(|unit| unit.as_ref())
        .is_some_and(|unit| unit.chars().count() > MAX_SERVING_UNIT_CHARS)
    {
        return Err(UpdateIngredientError::Invalid(format!(
            "serving_unit must be at most {MAX_SERVING_UNIT_CHARS} characters"
        )));
    }

    // A unit is only meaningful together with the grams it weighs, so validate
    // the record as it will be stored: a cleared size cannot leave a unit behind.
    let final_serving_size = match payload.serving_size {
        Some(size) => size,
        None => existing.serving_size,
    };
    let final_serving_unit = serving_unit
        .clone()
        .unwrap_or_else(|| existing.serving_unit.clone());

    if final_serving_unit.is_some() && final_serving_size.is_none() {
        return Err(UpdateIngredientError::Invalid(
            "serving_unit requires serving_size, the number of grams in one unit; \
             clear serving_unit to remove the serving"
                .into(),
        ));
    }

    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let txn = db.begin().await?;

    let name_changed = !names.is_empty();
    let mut ingredient = ingredients::ActiveModel {
        id: Set(id),
        updated_at: Set(now),
        ..Default::default()
    };

    if let Some(brand) = brand {
        ingredient.brand = Set(brand);
    }

    if barcode_provided {
        ingredient.barcode = Set(barcode);
    }

    if let Some(serving_size) = payload.serving_size {
        ingredient.serving_size = Set(serving_size);
    }

    if let Some(serving_unit) = serving_unit {
        ingredient.serving_unit = Set(serving_unit);
    }

    for (value, column) in [
        (payload.kcal, &mut ingredient.kcal),
        (payload.protein, &mut ingredient.protein),
        (payload.carbs, &mut ingredient.carbs),
        (payload.fat, &mut ingredient.fat),
        (payload.fiber, &mut ingredient.fiber),
    ] {
        if let Some(value) = value {
            *column = Set(Some(value));
        }
    }

    ingredient.update(&txn).await?;

    upsert_ingredient_locales(&txn, id, &names).await?;

    if let Some(nutrients) = payload.nutrients {
        // Resolve every nutrient in one query and validate the whole payload
        // before writing anything. Duplicate ids keep their last instruction.
        let mut ids = Vec::with_capacity(nutrients.len());
        let mut order = Vec::with_capacity(nutrients.len());
        for nutrient in &nutrients {
            let raw_id = nutrient.id.trim();
            if raw_id.is_empty() {
                return Err(UpdateIngredientError::Invalid(
                    "nutrient id must not be empty".into(),
                ));
            }
            let nutrient_id = NutrientId::from_key(raw_id)
                .map(|nutrient| nutrient.catalogue_id().to_owned())
                .unwrap_or_else(|| raw_id.to_owned());
            if !order.contains(&nutrient_id) {
                order.push(nutrient_id.clone());
            }
            ids.push(nutrient_id);
        }

        let definitions = nutrients::Entity::find()
            .filter(nutrients::Column::Id.is_in(ids.clone()))
            .all(&txn)
            .await?;
        let definitions = definitions
            .into_iter()
            .map(|definition| (definition.id, definition.default_unit))
            .collect::<HashMap<_, _>>();

        let mut actions: HashMap<String, Option<(f64, String, i64)>> = HashMap::new();
        for (index, nutrient) in nutrients.into_iter().enumerate() {
            let raw_id = nutrient.id.trim();
            let nutrient_id = NutrientId::from_key(raw_id)
                .map(|nutrient| nutrient.catalogue_id().to_owned())
                .unwrap_or_else(|| raw_id.to_owned());

            let Some(default_unit) = definitions.get(&nutrient_id) else {
                return Err(UpdateIngredientError::Invalid(format!(
                    "unknown nutrient id \"{raw_id}\""
                )));
            };

            // A null amount only removes the nutrient; an omitted amount is a
            // mistake rather than a removal.
            let amount = match nutrient.amount {
                Some(Some(amount)) => amount,
                Some(None) => {
                    actions.insert(nutrient_id, None);
                    continue;
                }
                None => {
                    return Err(UpdateIngredientError::Invalid(format!(
                        "nutrient {raw_id}: amount is required (use null to remove it)"
                    )));
                }
            };

            if !amount.is_finite() || amount < 0.0 {
                return Err(UpdateIngredientError::Invalid(format!(
                    "nutrient {raw_id}: amount must be a finite, non-negative number"
                )));
            }

            let unit = match trim_optional(nutrient.unit) {
                Some(unit) if unit.chars().count() <= MAX_UNIT_CHARS => unit,
                Some(_) => {
                    return Err(UpdateIngredientError::Invalid(format!(
                        "nutrient {raw_id}: unit must be at most {MAX_UNIT_CHARS} characters"
                    )));
                }
                None => default_unit.clone(),
            };

            actions.insert(nutrient_id, Some((amount, unit, (index + 1) as i64)));
        }

        delete_ingredient_nutrients(&txn, id, &order).await?;
        let inserts = order
            .iter()
            .filter_map(|nutrient_id| {
                let action = actions.get(nutrient_id)?.clone();
                action.map(|(amount, unit, sort_order)| {
                    (nutrient_id.clone(), amount, unit, sort_order)
                })
            })
            .collect::<Vec<_>>();
        insert_api_nutrients(&txn, id, &inserts).await?;
    }

    txn.commit().await?;

    // Names and macros both feed search results and the neighbour lists.
    crate::services::similarity::invalidate_cache();

    let response_locale = if name_changed {
        names
            .first()
            .map(|(locale, _)| locale.as_str())
            .unwrap_or(default_locale)
    } else {
        default_locale
    };

    find_detail_by_id(db, response_locale, id)
        .await?
        .ok_or_else(|| {
            UpdateIngredientError::Db(DbErr::RecordNotFound(format!(
                "ingredient {id} after update"
            )))
        })
}

/// Deletes an ingredient together with its localized names and nutrient
/// amounts, which the schema cascades. Returns `false` when no ingredient with
/// that id exists.
pub async fn delete(db: &DatabaseConnection, id: i64) -> Result<bool, DbErr> {
    let result = ingredients::Entity::delete_by_id(id).exec(db).await?;

    if result.rows_affected == 0 {
        return Ok(false);
    }

    // A removed ingredient changes the neighbour lists of every other one.
    crate::services::similarity::invalidate_cache();

    Ok(true)
}

async fn barcode_taken_by_other(
    db: &DatabaseConnection,
    barcode: &str,
    id: i64,
) -> Result<bool, DbErr> {
    let stmt = Statement::from_sql_and_values(
        Postgres,
        "SELECT 1 FROM ingredients WHERE barcode = $1 AND id != $2 LIMIT 1",
        [barcode.to_owned().into(), id.into()],
    );

    Ok(db.query_one_raw(stmt).await?.is_some())
}

async fn barcode_exists(db: &DatabaseConnection, barcode: &str) -> Result<bool, DbErr> {
    let stmt = Statement::from_sql_and_values(
        Postgres,
        "SELECT 1 FROM ingredients WHERE barcode = $1 LIMIT 1",
        [barcode.to_owned().into()],
    );

    Ok(db.query_one_raw(stmt).await?.is_some())
}

fn parse_integer(name: &str, value: &str) -> Result<i64, String> {
    value
        .parse()
        .map_err(|_| format!("{name}: invalid integer \"{value}\""))
}

fn trim_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}
