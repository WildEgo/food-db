//! Query text, kept as standalone `.sql` files so they can be read, formatted
//! and run against `nutrition.db` without touching Rust. Each constant embeds
//! its file at compile time; the comment at the top of each file documents its
//! positional parameters (`?1`, `?2`, ...) in bind order.

pub const INGREDIENT_BY_ID: &str = include_str!("ingredient_by_id.sql");
pub const INGREDIENTS_BY_IDS: &str = include_str!("ingredients_by_ids.sql");
pub const INGREDIENT_NUTRIENTS: &str = include_str!("ingredient_nutrients.sql");
pub const ALL_INGREDIENT_NUTRIENTS: &str = include_str!("ingredient_nutrients_all.sql");
pub const ALL_INGREDIENT_NUTRIENTS_FOR_IDS: &str =
    include_str!("ingredient_nutrients_all_for_ids.sql");

pub const INGREDIENTS_LIST: &str = include_str!("ingredients_list.sql");
pub const INGREDIENTS_LIST_COUNT: &str = include_str!("ingredients_list_count.sql");

pub const INGREDIENTS_BARCODE: &str = include_str!("ingredients_barcode.sql");
pub const INGREDIENTS_BARCODE_COUNT: &str = include_str!("ingredients_barcode_count.sql");

pub const INGREDIENTS_SEARCH: &str = include_str!("ingredients_search.sql");
pub const INGREDIENTS_SEARCH_COUNT: &str = include_str!("ingredients_search_count.sql");

pub const INGREDIENT_BY_SOURCE: &str = include_str!("ingredient_by_source.sql");
pub const INGREDIENT_ID_BY_SOURCE: &str = include_str!("ingredient_id_by_source.sql");

pub const NUTRIENT_DEFINITIONS: &str = include_str!("nutrient_definitions.sql");

pub const INSERT_INGREDIENT: &str = include_str!("insert_ingredient.sql");
pub const INSERT_INGREDIENT_LOCALE: &str = include_str!("insert_ingredient_locale.sql");
pub const INSERT_INGREDIENT_NUTRIENT: &str = include_str!("insert_ingredient_nutrient.sql");
pub const UPSERT_INGREDIENT_LOCALE: &str = include_str!("upsert_ingredient_locale.sql");
pub const DELETE_INGREDIENT_NUTRIENT: &str = include_str!("delete_ingredient_nutrient.sql");

pub const SIMILAR_INGREDIENTS_COUNT: &str = include_str!("similar_ingredients_count.sql");
pub const SIMILAR_INGREDIENTS_RATIO: &str = include_str!("similar_ingredients_ratio.sql");
pub const SIMILAR_INGREDIENTS_TOTAL: &str = include_str!("similar_ingredients_total.sql");
