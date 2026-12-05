//! Canonical nutrient normalization.
//!
//! Every external record is passed through [`standardize`] before it is
//! written to `nutrition.db`. It gives both providers the same vocabulary:
//!
//! * values are converted into the catalogue's default unit;
//! * derived nutrients are pre-calculated once, at import time, and stored like
//!   any other amount, so reads never recompute them and both databases expose
//!   the same set of comparable numbers.
//!
//! Only values that are missing are derived: a number reported by the provider
//! always wins over a calculated one. A reported energy of zero counts as
//! missing, since providers use it for "not measured".

use std::collections::{HashMap, HashSet};

use sea_orm::FromQueryResult;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A nutrient amount normalized to the local catalogue's vocabulary.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NutrientValue {
    pub id: String,
    pub name: String,
    pub category: String,
    pub amount: f64,
    pub unit: String,
}

/// The macro columns that live on the ingredient row instead of in the
/// nutrient breakdown. All amounts are per 100 g.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Macros {
    pub kcal: Option<f64>,
    pub protein: Option<f64>,
    pub carbs: Option<f64>,
    pub fat: Option<f64>,
    pub fiber: Option<f64>,
}

#[derive(Debug, Clone, FromQueryResult)]
pub struct NutrientDefinition {
    pub id: String,
    pub name: String,
    pub category: String,
    pub default_unit: String,
}

pub type NutrientDefinitions = HashMap<String, NutrientDefinition>;

/// Canonical nutrient ids, matching the USDA nutrient numbers the catalogue is
/// keyed by.
pub const ENERGY_KJ: &str = "268";
pub const SODIUM: &str = "307";
pub const SALT: &str = "10307";
pub const SUGARS_TOTAL: &str = "269";
pub const SATURATED_FAT: &str = "606";
pub const MONOUNSATURATED_FAT: &str = "645";
pub const POLYUNSATURATED_FAT: &str = "646";
pub const FOLATE_TOTAL: &str = "417";
pub const FOLATE_FOOD: &str = "432";
pub const FOLIC_ACID: &str = "431";
pub const FOLATE_DFE: &str = "435";
pub const VITAMIN_A_RAE: &str = "320";
pub const VITAMIN_A_IU: &str = "318";
pub const BETA_CAROTENE: &str = "321";
pub const NITROGEN: &str = "202";
pub const OMEGA_3: &str = "omega-3";
pub const OMEGA_6: &str = "omega-6";
pub const OMEGA_9: &str = "omega-9";

/// Individual sugars that add up to total sugars.
const SUGAR_COMPONENTS: &[&str] = &["210", "211", "212", "213", "214"];

/// Saturated fatty acids that add up to total saturated fat.
const SATURATED_FAT_COMPONENTS: &[&str] = &[
    "607", "608", "609", "610", "611", "612", "613", "614", "615",
];

/// Monounsaturated fatty acids that add up to total monounsaturated fat.
const MONOUNSATURATED_FAT_COMPONENTS: &[&str] = &["617", "625", "626", "630"];

/// Polyunsaturated fatty acids that add up to total polyunsaturated fat.
const POLYUNSATURATED_FAT_COMPONENTS: &[&str] = &[
    "618", "619", "620", "621", "624", "627", "628", "629", "631",
];

/// Omega-3 fatty acids: ALA, stearidonic, EPA, DPA and DHA.
const OMEGA_3_COMPONENTS: &[&str] = &["619", "627", "629", "631", "621"];

/// Omega-6 fatty acids: linoleic and arachidonic.
const OMEGA_6_COMPONENTS: &[&str] = &["618", "620"];

/// Omega-9 fatty acids: oleic and erucic.
const OMEGA_9_COMPONENTS: &[&str] = &["617", "630"];

/// Nutrients that are not part of the upstream catalogue but are needed so
/// derived aggregates can be stored with the same foreign-key guarantees.
/// Seeded into the `nutrients` table on startup.
pub const CANONICAL_NUTRIENTS: &[(&str, &str, &str, &str)] = &[
    (OMEGA_3, "Omega-3", "lipids", "g"),
    (OMEGA_6, "Omega-6", "lipids", "g"),
    (OMEGA_9, "Omega-9", "lipids", "g"),
];

/// Every nutrient the catalogue serves, exposed as an OpenAPI enum.
///
/// The serialized value is a descriptive key such as `"sodium"` or
/// `"vitamin-a-rae"`; each key maps back to the numeric id the database stores,
/// so provider imports and existing rows are unaffected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum NutrientId {
    /// Omega-3
    #[serde(rename = "omega-3")]
    Omega3,
    /// Omega-6
    #[serde(rename = "omega-6")]
    Omega6,
    /// Omega-9
    #[serde(rename = "omega-9")]
    Omega9,
    /// Nitrogen
    #[serde(rename = "nitrogen")]
    Nitrogen,
    /// Ash
    #[serde(rename = "ash")]
    Ash,
    /// Starch
    #[serde(rename = "starch")]
    Starch,
    /// Sucrose
    #[serde(rename = "sucrose")]
    Sucrose,
    /// Glucose
    #[serde(rename = "glucose")]
    Glucose,
    /// Fructose
    #[serde(rename = "fructose")]
    Fructose,
    /// Lactose
    #[serde(rename = "lactose")]
    Lactose,
    /// Maltose
    #[serde(rename = "maltose")]
    Maltose,
    /// Water
    #[serde(rename = "water")]
    Water,
    /// Energy (kJ)
    #[serde(rename = "energy-kj")]
    EnergyKj,
    /// Sugars (Total)
    #[serde(rename = "sugars-total")]
    SugarsTotal,
    /// Calcium
    #[serde(rename = "calcium")]
    Calcium,
    /// Iron
    #[serde(rename = "iron")]
    Iron,
    /// Magnesium
    #[serde(rename = "magnesium")]
    Magnesium,
    /// Phosphorus
    #[serde(rename = "phosphorus")]
    Phosphorus,
    /// Potassium
    #[serde(rename = "potassium")]
    Potassium,
    /// Sodium
    #[serde(rename = "sodium")]
    Sodium,
    /// Zinc
    #[serde(rename = "zinc")]
    Zinc,
    /// Copper
    #[serde(rename = "copper")]
    Copper,
    /// Fluoride
    #[serde(rename = "fluoride")]
    Fluoride,
    /// Manganese
    #[serde(rename = "manganese")]
    Manganese,
    /// Selenium
    #[serde(rename = "selenium")]
    Selenium,
    /// Vitamin A (IU)
    #[serde(rename = "vitamin-a-iu")]
    VitaminAIu,
    /// Vitamin A (RAE)
    #[serde(rename = "vitamin-a-rae")]
    VitaminARae,
    /// Beta-Carotene
    #[serde(rename = "beta-carotene")]
    BetaCarotene,
    /// Vitamin E (Alpha-Tocopherol)
    #[serde(rename = "vitamin-e-alpha-tocopherol")]
    VitaminEAlphaTocopherol,
    /// Vitamin D (IU)
    #[serde(rename = "vitamin-d-iu")]
    VitaminDIu,
    /// Vitamin D2
    #[serde(rename = "vitamin-d2")]
    VitaminD2,
    /// Vitamin D3
    #[serde(rename = "vitamin-d3")]
    VitaminD3,
    /// Vitamin D (D2 + D3)
    #[serde(rename = "vitamin-d-d2-d3")]
    VitaminDD2D3,
    /// Vitamin C
    #[serde(rename = "vitamin-c")]
    VitaminC,
    /// Thiamin (B1)
    #[serde(rename = "thiamin-b1")]
    ThiaminB1,
    /// Riboflavin (B2)
    #[serde(rename = "riboflavin-b2")]
    RiboflavinB2,
    /// Niacin (B3)
    #[serde(rename = "niacin-b3")]
    NiacinB3,
    /// Pantothenic Acid (B5)
    #[serde(rename = "pantothenic-acid-b5")]
    PantothenicAcidB5,
    /// Vitamin B6
    #[serde(rename = "vitamin-b6")]
    VitaminB6,
    /// Folate (Total)
    #[serde(rename = "folate-total")]
    FolateTotal,
    /// Vitamin B12
    #[serde(rename = "vitamin-b12")]
    VitaminB12,
    /// Choline
    #[serde(rename = "choline")]
    Choline,
    /// Vitamin K (Phylloquinone)
    #[serde(rename = "vitamin-k-phylloquinone")]
    VitaminKPhylloquinone,
    /// Folic Acid
    #[serde(rename = "folic-acid")]
    FolicAcid,
    /// Folate (Food)
    #[serde(rename = "folate-food")]
    FolateFood,
    /// Folate (DFE)
    #[serde(rename = "folate-dfe")]
    FolateDfe,
    /// Tryptophan
    #[serde(rename = "tryptophan")]
    Tryptophan,
    /// Threonine
    #[serde(rename = "threonine")]
    Threonine,
    /// Isoleucine
    #[serde(rename = "isoleucine")]
    Isoleucine,
    /// Leucine
    #[serde(rename = "leucine")]
    Leucine,
    /// Lysine
    #[serde(rename = "lysine")]
    Lysine,
    /// Methionine
    #[serde(rename = "methionine")]
    Methionine,
    /// Cystine
    #[serde(rename = "cystine")]
    Cystine,
    /// Phenylalanine
    #[serde(rename = "phenylalanine")]
    Phenylalanine,
    /// Tyrosine
    #[serde(rename = "tyrosine")]
    Tyrosine,
    /// Valine
    #[serde(rename = "valine")]
    Valine,
    /// Arginine
    #[serde(rename = "arginine")]
    Arginine,
    /// Histidine
    #[serde(rename = "histidine")]
    Histidine,
    /// Alanine
    #[serde(rename = "alanine")]
    Alanine,
    /// Aspartic Acid
    #[serde(rename = "aspartic-acid")]
    AsparticAcid,
    /// Glutamic Acid
    #[serde(rename = "glutamic-acid")]
    GlutamicAcid,
    /// Glycine
    #[serde(rename = "glycine")]
    Glycine,
    /// Proline
    #[serde(rename = "proline")]
    Proline,
    /// Serine
    #[serde(rename = "serine")]
    Serine,
    /// Hydroxyproline
    #[serde(rename = "hydroxyproline")]
    Hydroxyproline,
    /// Cysteine
    #[serde(rename = "cysteine")]
    Cysteine,
    /// Sugars (Added)
    #[serde(rename = "sugars-added")]
    SugarsAdded,
    /// Vitamin E (Added)
    #[serde(rename = "vitamin-e-added")]
    VitaminEAdded,
    /// Vitamin B12 (Added)
    #[serde(rename = "vitamin-b12-added")]
    VitaminB12Added,
    /// Cholesterol
    #[serde(rename = "cholesterol")]
    Cholesterol,
    /// Trans Fat
    #[serde(rename = "trans-fat")]
    TransFat,
    /// Saturated Fat
    #[serde(rename = "saturated-fat")]
    SaturatedFat,
    /// SFA 4:0 (Butyric)
    #[serde(rename = "sfa-4-0-butyric")]
    Sfa40Butyric,
    /// SFA 6:0 (Caproic)
    #[serde(rename = "sfa-6-0-caproic")]
    Sfa60Caproic,
    /// SFA 8:0 (Caprylic)
    #[serde(rename = "sfa-8-0-caprylic")]
    Sfa80Caprylic,
    /// SFA 10:0 (Capric)
    #[serde(rename = "sfa-10-0-capric")]
    Sfa100Capric,
    /// SFA 12:0 (Lauric)
    #[serde(rename = "sfa-12-0-lauric")]
    Sfa120Lauric,
    /// SFA 14:0 (Myristic)
    #[serde(rename = "sfa-14-0-myristic")]
    Sfa140Myristic,
    /// SFA 16:0 (Palmitic)
    #[serde(rename = "sfa-16-0-palmitic")]
    Sfa160Palmitic,
    /// SFA 18:0 (Stearic)
    #[serde(rename = "sfa-18-0-stearic")]
    Sfa180Stearic,
    /// SFA 20:0 (Arachidic)
    #[serde(rename = "sfa-20-0-arachidic")]
    Sfa200Arachidic,
    /// MUFA 18:1 (Oleic)
    #[serde(rename = "mufa-18-1-oleic")]
    Mufa181Oleic,
    /// PUFA 18:2 (Linoleic)
    #[serde(rename = "pufa-18-2-linoleic")]
    Pufa182Linoleic,
    /// PUFA 18:3 (Linolenic)
    #[serde(rename = "pufa-18-3-linolenic")]
    Pufa183Linolenic,
    /// PUFA 20:4 (Arachidonic)
    #[serde(rename = "pufa-20-4-arachidonic")]
    Pufa204Arachidonic,
    /// PUFA 22:6 (DHA)
    #[serde(rename = "pufa-22-6-dha")]
    Pufa226Dha,
    /// PUFA 22:1
    #[serde(rename = "pufa-22-1")]
    Pufa221,
    /// MUFA 14:1
    #[serde(rename = "mufa-14-1")]
    Mufa141,
    /// MUFA 16:1
    #[serde(rename = "mufa-16-1")]
    Mufa161,
    /// PUFA 18:4
    #[serde(rename = "pufa-18-4")]
    Pufa184,
    /// PUFA 20:1
    #[serde(rename = "pufa-20-1")]
    Pufa201,
    /// PUFA 20:5 (EPA)
    #[serde(rename = "pufa-20-5-epa")]
    Pufa205Epa,
    /// MUFA 22:1
    #[serde(rename = "mufa-22-1")]
    Mufa221,
    /// PUFA 22:5 (DPA)
    #[serde(rename = "pufa-22-5-dpa")]
    Pufa225Dpa,
    /// Monounsaturated Fat
    #[serde(rename = "monounsaturated-fat")]
    MonounsaturatedFat,
    /// Polyunsaturated Fat
    #[serde(rename = "polyunsaturated-fat")]
    PolyunsaturatedFat,
    /// Salt
    #[serde(rename = "salt")]
    Salt,
}

impl NutrientId {
    /// The descriptive key this nutrient is serialized as.
    pub fn key(self) -> &'static str {
        match self {
            Self::Omega3 => "omega-3",
            Self::Omega6 => "omega-6",
            Self::Omega9 => "omega-9",
            Self::Nitrogen => "nitrogen",
            Self::Ash => "ash",
            Self::Starch => "starch",
            Self::Sucrose => "sucrose",
            Self::Glucose => "glucose",
            Self::Fructose => "fructose",
            Self::Lactose => "lactose",
            Self::Maltose => "maltose",
            Self::Water => "water",
            Self::EnergyKj => "energy-kj",
            Self::SugarsTotal => "sugars-total",
            Self::Calcium => "calcium",
            Self::Iron => "iron",
            Self::Magnesium => "magnesium",
            Self::Phosphorus => "phosphorus",
            Self::Potassium => "potassium",
            Self::Sodium => "sodium",
            Self::Zinc => "zinc",
            Self::Copper => "copper",
            Self::Fluoride => "fluoride",
            Self::Manganese => "manganese",
            Self::Selenium => "selenium",
            Self::VitaminAIu => "vitamin-a-iu",
            Self::VitaminARae => "vitamin-a-rae",
            Self::BetaCarotene => "beta-carotene",
            Self::VitaminEAlphaTocopherol => "vitamin-e-alpha-tocopherol",
            Self::VitaminDIu => "vitamin-d-iu",
            Self::VitaminD2 => "vitamin-d2",
            Self::VitaminD3 => "vitamin-d3",
            Self::VitaminDD2D3 => "vitamin-d-d2-d3",
            Self::VitaminC => "vitamin-c",
            Self::ThiaminB1 => "thiamin-b1",
            Self::RiboflavinB2 => "riboflavin-b2",
            Self::NiacinB3 => "niacin-b3",
            Self::PantothenicAcidB5 => "pantothenic-acid-b5",
            Self::VitaminB6 => "vitamin-b6",
            Self::FolateTotal => "folate-total",
            Self::VitaminB12 => "vitamin-b12",
            Self::Choline => "choline",
            Self::VitaminKPhylloquinone => "vitamin-k-phylloquinone",
            Self::FolicAcid => "folic-acid",
            Self::FolateFood => "folate-food",
            Self::FolateDfe => "folate-dfe",
            Self::Tryptophan => "tryptophan",
            Self::Threonine => "threonine",
            Self::Isoleucine => "isoleucine",
            Self::Leucine => "leucine",
            Self::Lysine => "lysine",
            Self::Methionine => "methionine",
            Self::Cystine => "cystine",
            Self::Phenylalanine => "phenylalanine",
            Self::Tyrosine => "tyrosine",
            Self::Valine => "valine",
            Self::Arginine => "arginine",
            Self::Histidine => "histidine",
            Self::Alanine => "alanine",
            Self::AsparticAcid => "aspartic-acid",
            Self::GlutamicAcid => "glutamic-acid",
            Self::Glycine => "glycine",
            Self::Proline => "proline",
            Self::Serine => "serine",
            Self::Hydroxyproline => "hydroxyproline",
            Self::Cysteine => "cysteine",
            Self::SugarsAdded => "sugars-added",
            Self::VitaminEAdded => "vitamin-e-added",
            Self::VitaminB12Added => "vitamin-b12-added",
            Self::Cholesterol => "cholesterol",
            Self::TransFat => "trans-fat",
            Self::SaturatedFat => "saturated-fat",
            Self::Sfa40Butyric => "sfa-4-0-butyric",
            Self::Sfa60Caproic => "sfa-6-0-caproic",
            Self::Sfa80Caprylic => "sfa-8-0-caprylic",
            Self::Sfa100Capric => "sfa-10-0-capric",
            Self::Sfa120Lauric => "sfa-12-0-lauric",
            Self::Sfa140Myristic => "sfa-14-0-myristic",
            Self::Sfa160Palmitic => "sfa-16-0-palmitic",
            Self::Sfa180Stearic => "sfa-18-0-stearic",
            Self::Sfa200Arachidic => "sfa-20-0-arachidic",
            Self::Mufa181Oleic => "mufa-18-1-oleic",
            Self::Pufa182Linoleic => "pufa-18-2-linoleic",
            Self::Pufa183Linolenic => "pufa-18-3-linolenic",
            Self::Pufa204Arachidonic => "pufa-20-4-arachidonic",
            Self::Pufa226Dha => "pufa-22-6-dha",
            Self::Pufa221 => "pufa-22-1",
            Self::Mufa141 => "mufa-14-1",
            Self::Mufa161 => "mufa-16-1",
            Self::Pufa184 => "pufa-18-4",
            Self::Pufa201 => "pufa-20-1",
            Self::Pufa205Epa => "pufa-20-5-epa",
            Self::Mufa221 => "mufa-22-1",
            Self::Pufa225Dpa => "pufa-22-5-dpa",
            Self::MonounsaturatedFat => "monounsaturated-fat",
            Self::PolyunsaturatedFat => "polyunsaturated-fat",
            Self::Salt => "salt",
        }
    }

    /// The id `nutrition.db` stores for this nutrient.
    pub fn catalogue_id(self) -> &'static str {
        match self {
            Self::Omega3 => "omega-3",
            Self::Omega6 => "omega-6",
            Self::Omega9 => "omega-9",
            Self::Nitrogen => "202",
            Self::Ash => "207",
            Self::Starch => "209",
            Self::Sucrose => "210",
            Self::Glucose => "211",
            Self::Fructose => "212",
            Self::Lactose => "213",
            Self::Maltose => "214",
            Self::Water => "255",
            Self::EnergyKj => "268",
            Self::SugarsTotal => "269",
            Self::Calcium => "301",
            Self::Iron => "303",
            Self::Magnesium => "304",
            Self::Phosphorus => "305",
            Self::Potassium => "306",
            Self::Sodium => "307",
            Self::Zinc => "309",
            Self::Copper => "312",
            Self::Fluoride => "313",
            Self::Manganese => "315",
            Self::Selenium => "317",
            Self::VitaminAIu => "318",
            Self::VitaminARae => "320",
            Self::BetaCarotene => "321",
            Self::VitaminEAlphaTocopherol => "323",
            Self::VitaminDIu => "324",
            Self::VitaminD2 => "325",
            Self::VitaminD3 => "326",
            Self::VitaminDD2D3 => "328",
            Self::VitaminC => "401",
            Self::ThiaminB1 => "404",
            Self::RiboflavinB2 => "405",
            Self::NiacinB3 => "406",
            Self::PantothenicAcidB5 => "410",
            Self::VitaminB6 => "415",
            Self::FolateTotal => "417",
            Self::VitaminB12 => "418",
            Self::Choline => "421",
            Self::VitaminKPhylloquinone => "430",
            Self::FolicAcid => "431",
            Self::FolateFood => "432",
            Self::FolateDfe => "435",
            Self::Tryptophan => "501",
            Self::Threonine => "502",
            Self::Isoleucine => "503",
            Self::Leucine => "504",
            Self::Lysine => "505",
            Self::Methionine => "506",
            Self::Cystine => "507",
            Self::Phenylalanine => "508",
            Self::Tyrosine => "509",
            Self::Valine => "510",
            Self::Arginine => "511",
            Self::Histidine => "512",
            Self::Alanine => "513",
            Self::AsparticAcid => "514",
            Self::GlutamicAcid => "515",
            Self::Glycine => "516",
            Self::Proline => "517",
            Self::Serine => "518",
            Self::Hydroxyproline => "521",
            Self::Cysteine => "526",
            Self::SugarsAdded => "539",
            Self::VitaminEAdded => "573",
            Self::VitaminB12Added => "578",
            Self::Cholesterol => "601",
            Self::TransFat => "605",
            Self::SaturatedFat => "606",
            Self::Sfa40Butyric => "607",
            Self::Sfa60Caproic => "608",
            Self::Sfa80Caprylic => "609",
            Self::Sfa100Capric => "610",
            Self::Sfa120Lauric => "611",
            Self::Sfa140Myristic => "612",
            Self::Sfa160Palmitic => "613",
            Self::Sfa180Stearic => "614",
            Self::Sfa200Arachidic => "615",
            Self::Mufa181Oleic => "617",
            Self::Pufa182Linoleic => "618",
            Self::Pufa183Linolenic => "619",
            Self::Pufa204Arachidonic => "620",
            Self::Pufa226Dha => "621",
            Self::Pufa221 => "624",
            Self::Mufa141 => "625",
            Self::Mufa161 => "626",
            Self::Pufa184 => "627",
            Self::Pufa201 => "628",
            Self::Pufa205Epa => "629",
            Self::Mufa221 => "630",
            Self::Pufa225Dpa => "631",
            Self::MonounsaturatedFat => "645",
            Self::PolyunsaturatedFat => "646",
            Self::Salt => "10307",
        }
    }

    /// Resolves a descriptive key, as sent by an API client.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "omega-3" => Some(Self::Omega3),
            "omega-6" => Some(Self::Omega6),
            "omega-9" => Some(Self::Omega9),
            "nitrogen" => Some(Self::Nitrogen),
            "ash" => Some(Self::Ash),
            "starch" => Some(Self::Starch),
            "sucrose" => Some(Self::Sucrose),
            "glucose" => Some(Self::Glucose),
            "fructose" => Some(Self::Fructose),
            "lactose" => Some(Self::Lactose),
            "maltose" => Some(Self::Maltose),
            "water" => Some(Self::Water),
            "energy-kj" => Some(Self::EnergyKj),
            "sugars-total" => Some(Self::SugarsTotal),
            "calcium" => Some(Self::Calcium),
            "iron" => Some(Self::Iron),
            "magnesium" => Some(Self::Magnesium),
            "phosphorus" => Some(Self::Phosphorus),
            "potassium" => Some(Self::Potassium),
            "sodium" => Some(Self::Sodium),
            "zinc" => Some(Self::Zinc),
            "copper" => Some(Self::Copper),
            "fluoride" => Some(Self::Fluoride),
            "manganese" => Some(Self::Manganese),
            "selenium" => Some(Self::Selenium),
            "vitamin-a-iu" => Some(Self::VitaminAIu),
            "vitamin-a-rae" => Some(Self::VitaminARae),
            "beta-carotene" => Some(Self::BetaCarotene),
            "vitamin-e-alpha-tocopherol" => Some(Self::VitaminEAlphaTocopherol),
            "vitamin-d-iu" => Some(Self::VitaminDIu),
            "vitamin-d2" => Some(Self::VitaminD2),
            "vitamin-d3" => Some(Self::VitaminD3),
            "vitamin-d-d2-d3" => Some(Self::VitaminDD2D3),
            "vitamin-c" => Some(Self::VitaminC),
            "thiamin-b1" => Some(Self::ThiaminB1),
            "riboflavin-b2" => Some(Self::RiboflavinB2),
            "niacin-b3" => Some(Self::NiacinB3),
            "pantothenic-acid-b5" => Some(Self::PantothenicAcidB5),
            "vitamin-b6" => Some(Self::VitaminB6),
            "folate-total" => Some(Self::FolateTotal),
            "vitamin-b12" => Some(Self::VitaminB12),
            "choline" => Some(Self::Choline),
            "vitamin-k-phylloquinone" => Some(Self::VitaminKPhylloquinone),
            "folic-acid" => Some(Self::FolicAcid),
            "folate-food" => Some(Self::FolateFood),
            "folate-dfe" => Some(Self::FolateDfe),
            "tryptophan" => Some(Self::Tryptophan),
            "threonine" => Some(Self::Threonine),
            "isoleucine" => Some(Self::Isoleucine),
            "leucine" => Some(Self::Leucine),
            "lysine" => Some(Self::Lysine),
            "methionine" => Some(Self::Methionine),
            "cystine" => Some(Self::Cystine),
            "phenylalanine" => Some(Self::Phenylalanine),
            "tyrosine" => Some(Self::Tyrosine),
            "valine" => Some(Self::Valine),
            "arginine" => Some(Self::Arginine),
            "histidine" => Some(Self::Histidine),
            "alanine" => Some(Self::Alanine),
            "aspartic-acid" => Some(Self::AsparticAcid),
            "glutamic-acid" => Some(Self::GlutamicAcid),
            "glycine" => Some(Self::Glycine),
            "proline" => Some(Self::Proline),
            "serine" => Some(Self::Serine),
            "hydroxyproline" => Some(Self::Hydroxyproline),
            "cysteine" => Some(Self::Cysteine),
            "sugars-added" => Some(Self::SugarsAdded),
            "vitamin-e-added" => Some(Self::VitaminEAdded),
            "vitamin-b12-added" => Some(Self::VitaminB12Added),
            "cholesterol" => Some(Self::Cholesterol),
            "trans-fat" => Some(Self::TransFat),
            "saturated-fat" => Some(Self::SaturatedFat),
            "sfa-4-0-butyric" => Some(Self::Sfa40Butyric),
            "sfa-6-0-caproic" => Some(Self::Sfa60Caproic),
            "sfa-8-0-caprylic" => Some(Self::Sfa80Caprylic),
            "sfa-10-0-capric" => Some(Self::Sfa100Capric),
            "sfa-12-0-lauric" => Some(Self::Sfa120Lauric),
            "sfa-14-0-myristic" => Some(Self::Sfa140Myristic),
            "sfa-16-0-palmitic" => Some(Self::Sfa160Palmitic),
            "sfa-18-0-stearic" => Some(Self::Sfa180Stearic),
            "sfa-20-0-arachidic" => Some(Self::Sfa200Arachidic),
            "mufa-18-1-oleic" => Some(Self::Mufa181Oleic),
            "pufa-18-2-linoleic" => Some(Self::Pufa182Linoleic),
            "pufa-18-3-linolenic" => Some(Self::Pufa183Linolenic),
            "pufa-20-4-arachidonic" => Some(Self::Pufa204Arachidonic),
            "pufa-22-6-dha" => Some(Self::Pufa226Dha),
            "pufa-22-1" => Some(Self::Pufa221),
            "mufa-14-1" => Some(Self::Mufa141),
            "mufa-16-1" => Some(Self::Mufa161),
            "pufa-18-4" => Some(Self::Pufa184),
            "pufa-20-1" => Some(Self::Pufa201),
            "pufa-20-5-epa" => Some(Self::Pufa205Epa),
            "mufa-22-1" => Some(Self::Mufa221),
            "pufa-22-5-dpa" => Some(Self::Pufa225Dpa),
            "monounsaturated-fat" => Some(Self::MonounsaturatedFat),
            "polyunsaturated-fat" => Some(Self::PolyunsaturatedFat),
            "salt" => Some(Self::Salt),
            _ => None,
        }
    }

    /// Resolves the id stored in the database.
    pub fn from_catalogue_id(id: &str) -> Option<Self> {
        match id {
            "omega-3" => Some(Self::Omega3),
            "omega-6" => Some(Self::Omega6),
            "omega-9" => Some(Self::Omega9),
            "202" => Some(Self::Nitrogen),
            "207" => Some(Self::Ash),
            "209" => Some(Self::Starch),
            "210" => Some(Self::Sucrose),
            "211" => Some(Self::Glucose),
            "212" => Some(Self::Fructose),
            "213" => Some(Self::Lactose),
            "214" => Some(Self::Maltose),
            "255" => Some(Self::Water),
            "268" => Some(Self::EnergyKj),
            "269" => Some(Self::SugarsTotal),
            "301" => Some(Self::Calcium),
            "303" => Some(Self::Iron),
            "304" => Some(Self::Magnesium),
            "305" => Some(Self::Phosphorus),
            "306" => Some(Self::Potassium),
            "307" => Some(Self::Sodium),
            "309" => Some(Self::Zinc),
            "312" => Some(Self::Copper),
            "313" => Some(Self::Fluoride),
            "315" => Some(Self::Manganese),
            "317" => Some(Self::Selenium),
            "318" => Some(Self::VitaminAIu),
            "320" => Some(Self::VitaminARae),
            "321" => Some(Self::BetaCarotene),
            "323" => Some(Self::VitaminEAlphaTocopherol),
            "324" => Some(Self::VitaminDIu),
            "325" => Some(Self::VitaminD2),
            "326" => Some(Self::VitaminD3),
            "328" => Some(Self::VitaminDD2D3),
            "401" => Some(Self::VitaminC),
            "404" => Some(Self::ThiaminB1),
            "405" => Some(Self::RiboflavinB2),
            "406" => Some(Self::NiacinB3),
            "410" => Some(Self::PantothenicAcidB5),
            "415" => Some(Self::VitaminB6),
            "417" => Some(Self::FolateTotal),
            "418" => Some(Self::VitaminB12),
            "421" => Some(Self::Choline),
            "430" => Some(Self::VitaminKPhylloquinone),
            "431" => Some(Self::FolicAcid),
            "432" => Some(Self::FolateFood),
            "435" => Some(Self::FolateDfe),
            "501" => Some(Self::Tryptophan),
            "502" => Some(Self::Threonine),
            "503" => Some(Self::Isoleucine),
            "504" => Some(Self::Leucine),
            "505" => Some(Self::Lysine),
            "506" => Some(Self::Methionine),
            "507" => Some(Self::Cystine),
            "508" => Some(Self::Phenylalanine),
            "509" => Some(Self::Tyrosine),
            "510" => Some(Self::Valine),
            "511" => Some(Self::Arginine),
            "512" => Some(Self::Histidine),
            "513" => Some(Self::Alanine),
            "514" => Some(Self::AsparticAcid),
            "515" => Some(Self::GlutamicAcid),
            "516" => Some(Self::Glycine),
            "517" => Some(Self::Proline),
            "518" => Some(Self::Serine),
            "521" => Some(Self::Hydroxyproline),
            "526" => Some(Self::Cysteine),
            "539" => Some(Self::SugarsAdded),
            "573" => Some(Self::VitaminEAdded),
            "578" => Some(Self::VitaminB12Added),
            "601" => Some(Self::Cholesterol),
            "605" => Some(Self::TransFat),
            "606" => Some(Self::SaturatedFat),
            "607" => Some(Self::Sfa40Butyric),
            "608" => Some(Self::Sfa60Caproic),
            "609" => Some(Self::Sfa80Caprylic),
            "610" => Some(Self::Sfa100Capric),
            "611" => Some(Self::Sfa120Lauric),
            "612" => Some(Self::Sfa140Myristic),
            "613" => Some(Self::Sfa160Palmitic),
            "614" => Some(Self::Sfa180Stearic),
            "615" => Some(Self::Sfa200Arachidic),
            "617" => Some(Self::Mufa181Oleic),
            "618" => Some(Self::Pufa182Linoleic),
            "619" => Some(Self::Pufa183Linolenic),
            "620" => Some(Self::Pufa204Arachidonic),
            "621" => Some(Self::Pufa226Dha),
            "624" => Some(Self::Pufa221),
            "625" => Some(Self::Mufa141),
            "626" => Some(Self::Mufa161),
            "627" => Some(Self::Pufa184),
            "628" => Some(Self::Pufa201),
            "629" => Some(Self::Pufa205Epa),
            "630" => Some(Self::Mufa221),
            "631" => Some(Self::Pufa225Dpa),
            "645" => Some(Self::MonounsaturatedFat),
            "646" => Some(Self::PolyunsaturatedFat),
            "10307" => Some(Self::Salt),
            _ => None,
        }
    }
}

/// The descriptive key for a catalogue id, or the id itself when a nutrient is
/// not part of the enum yet.
pub fn nutrient_key(id: &str) -> &str {
    match NutrientId::from_catalogue_id(id) {
        Some(nutrient) => nutrient.key(),
        None => id,
    }
}

/// Serializes a stored nutrient id as its descriptive key, so responses only
/// ever expose the enum values while the database keeps its numeric ids.
pub fn serialize_nutrient_id<S>(id: &str, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(nutrient_key(id))
}

/// Category a nutrient belongs to, matching `nutrients.category`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum NutrientCategory {
    #[serde(rename = "general")]
    General,
    #[serde(rename = "carbs")]
    Carbs,
    #[serde(rename = "lipids")]
    Lipids,
    #[serde(rename = "proteins")]
    Proteins,
    #[serde(rename = "vitamins")]
    Vitamins,
    #[serde(rename = "minerals")]
    Minerals,
}

/// Unit an amount is expressed in, matching `nutrients.default_unit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum NutrientUnit {
    #[serde(rename = "g")]
    Grams,
    #[serde(rename = "mg")]
    Milligrams,
    #[serde(rename = "µg")]
    Micrograms,
    #[serde(rename = "kj")]
    Kilojoules,
    #[serde(rename = "iu")]
    InternationalUnits,
}

/// Grams per unit, used to convert provider amounts into the unit the local
/// catalogue stores for that nutrient.
pub fn grams_per_unit(unit: &str) -> Option<f64> {
    // Providers are inconsistent about case (USDA sends "UG", the catalogue
    // stores "µg"), so compare lowercased.
    match unit.trim().to_lowercase().as_str() {
        "g" | "gram" | "grams" => Some(1.0),
        "mg" | "milligram" | "milligrams" => Some(1e-3),
        "µg" | "μg" | "ug" | "mcg" | "microgram" | "micrograms" => Some(1e-6),
        _ => None,
    }
}

pub fn convert_amount(value: f64, from: &str, to: &str) -> Option<f64> {
    match (grams_per_unit(from), grams_per_unit(to)) {
        (Some(from), Some(to)) => Some(value * from / to),
        // Units that are not masses (IU, kcal, ...) only pass through unchanged.
        _ if from.trim().eq_ignore_ascii_case(to.trim()) => Some(value),
        _ => None,
    }
}

pub fn round(value: f64) -> f64 {
    (value * 1_000_000.0).round() / 1_000_000.0
}

/// Reads the serving weight out of a free-form label such as `"15 g"`,
/// `"1 tbsp (15 g)"` or `"30g"`. Only gram amounts are trusted: a millilitre
/// serving is a volume, not a mass, and stays unknown. The last gram amount
/// wins, which is the one usually given in parentheses.
pub fn serving_grams_from_label(label: &str) -> Option<f64> {
    let normalized = label.trim().replace(',', ".");
    let mut grams = None;
    let mut pending: Option<f64> = None;

    for token in normalized.split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == '×')
    {
        if token.is_empty() {
            continue;
        }

        // A token is either a bare number, a bare unit, or both glued together
        // ("15g"). Anything before the unit is the number.
        let split = token
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(token.len());
        let (number, unit) = token.split_at(split);

        if !number.is_empty() {
            pending = number.parse().ok();
        }

        let unit = unit.trim_matches(|c: char| !c.is_ascii_alphabetic());

        // A bare number is the amount the next token may qualify.
        if unit.is_empty() {
            continue;
        }

        match unit.to_ascii_lowercase().as_str() {
            "g" | "gr" | "grs" | "gram" | "grams" => {
                if let Some(value) = pending.take() {
                    grams = Some(value);
                }
            }
            // Any other unit consumes the number, so "1 tbsp (15 g)" keeps 15.
            _ => pending = None,
        }
    }

    grams.filter(|grams| grams.is_finite() && *grams > 0.0)
}

fn amount_of(nutrients: &[NutrientValue], id: &str) -> Option<f64> {
    nutrients
        .iter()
        .find(|nutrient| nutrient.id == id)
        .map(|nutrient| nutrient.amount)
}

/// Normalizes a provider record and appends every derivable value that the
/// provider did not report.
pub fn standardize(
    macros: &mut Macros,
    nutrients: &mut Vec<NutrientValue>,
    defs: &NutrientDefinitions,
) {
    let mut present: HashSet<String> = nutrients
        .iter()
        .map(|nutrient| nutrient.id.clone())
        .collect();

    // Protein can be derived from nitrogen with the standard 6.25 factor when
    // a provider reports only the latter.
    if macros.protein.is_none()
        && let Some(nitrogen) = amount_of(nutrients, NITROGEN)
    {
        macros.protein = Some(nitrogen * 6.25);
    }

    // Energy: prefer the provider's kcal, then kJ, then the Atwater estimate.
    // Providers (USDA in particular) report 0 when a value was never measured,
    // so a non-positive amount counts as missing and falls through.
    macros.kcal = macros.kcal.filter(|kcal| *kcal > 0.0);

    if macros.kcal.is_none()
        && let Some(kilojoules) = amount_of(nutrients, ENERGY_KJ).filter(|kj| *kj > 0.0)
    {
        macros.kcal = Some(kilojoules / 4.184);
    }

    if macros.kcal.is_none()
        && let (Some(protein), Some(carbs), Some(fat)) = (macros.protein, macros.carbs, macros.fat)
    {
        macros.kcal = Some(protein * 4.0 + carbs * 4.0 + fat * 9.0);
    }

    if let Some(kcal) = macros.kcal {
        add_derived(nutrients, defs, &mut present, ENERGY_KJ, kcal * 4.184);
    }

    // Sodium and salt are two labels for the same measurement; EU products
    // report salt, US products report sodium.
    match (amount_of(nutrients, SODIUM), amount_of(nutrients, SALT)) {
        (Some(sodium_mg), None) => {
            add_derived(nutrients, defs, &mut present, SALT, sodium_mg / 400.0);
        }
        (None, Some(salt_g)) => {
            add_derived(nutrients, defs, &mut present, SODIUM, salt_g * 400.0);
        }
        _ => {}
    }

    // Folate: total folate is the sum of food folate and folic acid, and DFE
    // weights each folic acid microgram as 1.7 food-folate micrograms.
    if amount_of(nutrients, FOLATE_TOTAL).is_none()
        && let Some(total) = sum_of(nutrients, &[FOLATE_FOOD, FOLIC_ACID])
    {
        add_derived(nutrients, defs, &mut present, FOLATE_TOTAL, total);
    }

    if amount_of(nutrients, FOLATE_DFE).is_none() {
        let food = amount_of(nutrients, FOLATE_FOOD);
        let folic_acid = amount_of(nutrients, FOLIC_ACID);
        let total = amount_of(nutrients, FOLATE_TOTAL);

        let dfe = match (food, folic_acid) {
            (Some(food), Some(folic_acid)) => Some(food + 1.7 * folic_acid),
            (Some(food), None) => Some(food),
            (None, Some(folic_acid)) => Some(1.7 * folic_acid),
            (None, None) => total,
        };

        if let Some(dfe) = dfe {
            add_derived(nutrients, defs, &mut present, FOLATE_DFE, dfe);
        }
    }

    // Vitamin A: 1 IU is 0.3 µg RAE for retinol, while beta-carotene converts
    // at 12 µg to 1 µg RAE. Use whichever estimate is available.
    if amount_of(nutrients, VITAMIN_A_RAE).is_none() {
        let from_iu = amount_of(nutrients, VITAMIN_A_IU).map(|iu| iu * 0.3);
        let from_carotene = amount_of(nutrients, BETA_CAROTENE).map(|carotene| carotene / 12.0);
        let rae = match (from_iu, from_carotene) {
            (Some(iu), Some(carotene)) => Some(iu.max(carotene)),
            (Some(iu), None) => Some(iu),
            (None, Some(carotene)) => Some(carotene),
            (None, None) => None,
        };

        if let Some(rae) = rae {
            add_derived(nutrients, defs, &mut present, VITAMIN_A_RAE, rae);
        }
    }

    // Totals for compound nutrients whose components are reported separately.
    derive_sum(
        nutrients,
        defs,
        &mut present,
        SUGARS_TOTAL,
        SUGAR_COMPONENTS,
    );
    derive_sum(
        nutrients,
        defs,
        &mut present,
        SATURATED_FAT,
        SATURATED_FAT_COMPONENTS,
    );
    derive_sum(
        nutrients,
        defs,
        &mut present,
        MONOUNSATURATED_FAT,
        MONOUNSATURATED_FAT_COMPONENTS,
    );
    derive_sum(
        nutrients,
        defs,
        &mut present,
        POLYUNSATURATED_FAT,
        POLYUNSATURATED_FAT_COMPONENTS,
    );

    // Omega aggregates cut the fatty acids by their double-bond position
    // instead of by saturation, which is what Cronometer and EU labels use.
    derive_sum(nutrients, defs, &mut present, OMEGA_3, OMEGA_3_COMPONENTS);
    derive_sum(nutrients, defs, &mut present, OMEGA_6, OMEGA_6_COMPONENTS);
    derive_sum(nutrients, defs, &mut present, OMEGA_9, OMEGA_9_COMPONENTS);
}

fn sum_of(nutrients: &[NutrientValue], ids: &[&str]) -> Option<f64> {
    let mut found = false;
    let mut total = 0.0;

    for id in ids {
        if let Some(amount) = amount_of(nutrients, id) {
            found = true;
            total += amount;
        }
    }

    found.then_some(total)
}

fn derive_sum(
    nutrients: &mut Vec<NutrientValue>,
    defs: &NutrientDefinitions,
    present: &mut HashSet<String>,
    total_id: &str,
    components: &[&str],
) {
    if present.contains(total_id) {
        return;
    }

    if let Some(total) = sum_of(nutrients, components) {
        add_derived(nutrients, defs, present, total_id, total);
    }
}

/// Appends a calculated amount, but only when the nutrient is absent from the
/// provider record and the catalogue knows its definition.
fn add_derived(
    nutrients: &mut Vec<NutrientValue>,
    defs: &NutrientDefinitions,
    present: &mut HashSet<String>,
    id: &str,
    amount: f64,
) {
    if present.contains(id) || !amount.is_finite() || amount < 0.0 {
        return;
    }

    let Some(def) = defs.get(id) else {
        return;
    };

    nutrients.push(NutrientValue {
        id: def.id.clone(),
        name: def.name.clone(),
        category: def.category.clone(),
        amount: round(amount),
        unit: def.default_unit.clone(),
    });
    present.insert(id.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Definitions for every nutrient the derivations can emit.
    fn definitions() -> NutrientDefinitions {
        [
            (ENERGY_KJ, "Energy (kJ)", "general", "kj"),
            (SODIUM, "Sodium", "minerals", "mg"),
            (SALT, "Salt", "minerals", "g"),
            (SUGARS_TOTAL, "Sugars (Total)", "carbs", "g"),
            (SATURATED_FAT, "Saturated Fat", "lipids", "g"),
            (MONOUNSATURATED_FAT, "Monounsaturated Fat", "lipids", "g"),
            (POLYUNSATURATED_FAT, "Polyunsaturated Fat", "lipids", "g"),
            (FOLATE_TOTAL, "Folate (Total)", "vitamins", "µg"),
            (FOLATE_FOOD, "Folate (Food)", "vitamins", "µg"),
            (FOLIC_ACID, "Folic Acid", "vitamins", "µg"),
            (FOLATE_DFE, "Folate (DFE)", "vitamins", "µg"),
            (VITAMIN_A_RAE, "Vitamin A (RAE)", "vitamins", "µg"),
            (VITAMIN_A_IU, "Vitamin A (IU)", "vitamins", "iu"),
            (BETA_CAROTENE, "Beta-Carotene", "vitamins", "µg"),
            (NITROGEN, "Nitrogen", "general", "g"),
            (OMEGA_3, "Omega-3", "lipids", "g"),
            (OMEGA_6, "Omega-6", "lipids", "g"),
            (OMEGA_9, "Omega-9", "lipids", "g"),
            ("210", "Sucrose", "carbs", "g"),
            ("211", "Glucose", "carbs", "g"),
            ("212", "Fructose", "carbs", "g"),
            ("617", "MUFA 18:1 (Oleic)", "lipids", "g"),
            ("618", "PUFA 18:2 (Linoleic)", "lipids", "g"),
            ("607", "SFA 4:0 (Butyric)", "lipids", "g"),
            ("619", "PUFA 18:3 (Linolenic)", "lipids", "g"),
            ("620", "PUFA 20:4 (Arachidonic)", "lipids", "g"),
            ("621", "PUFA 22:6 (DHA)", "lipids", "g"),
            ("627", "PUFA 18:4", "lipids", "g"),
            ("629", "PUFA 20:5 (EPA)", "lipids", "g"),
            ("630", "MUFA 22:1", "lipids", "g"),
            ("631", "PUFA 22:5 (DPA)", "lipids", "g"),
        ]
        .into_iter()
        .map(|(id, name, category, unit)| {
            (
                id.to_string(),
                NutrientDefinition {
                    id: id.to_string(),
                    name: name.to_string(),
                    category: category.to_string(),
                    default_unit: unit.to_string(),
                },
            )
        })
        .collect()
    }

    fn nutrient(defs: &NutrientDefinitions, id: &str, amount: f64) -> NutrientValue {
        let def = &defs[id];

        NutrientValue {
            id: def.id.clone(),
            name: def.name.clone(),
            category: def.category.clone(),
            amount,
            unit: def.default_unit.clone(),
        }
    }

    #[test]
    fn derives_energy_from_macros_and_stores_kilojoules() {
        let defs = definitions();
        let mut macros = Macros {
            protein: Some(10.0),
            carbs: Some(20.0),
            fat: Some(5.0),
            ..Default::default()
        };
        let mut nutrients = Vec::new();

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(macros.kcal, Some(165.0));
        assert_eq!(amount_of(&nutrients, ENERGY_KJ), Some(690.36));
    }

    #[test]
    fn derives_energy_from_kilojoules_before_macros() {
        let defs = definitions();
        let mut macros = Macros {
            protein: Some(10.0),
            carbs: Some(20.0),
            fat: Some(5.0),
            ..Default::default()
        };
        let mut nutrients = vec![nutrient(&defs, ENERGY_KJ, 1000.0)];

        standardize(&mut macros, &mut nutrients, &defs);

        assert!((macros.kcal.unwrap() - 239.0057).abs() < 1e-4);
    }

    #[test]
    fn keeps_provider_energy() {
        let defs = definitions();
        let mut macros = Macros {
            kcal: Some(200.0),
            ..Default::default()
        };
        let mut nutrients = Vec::new();

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(macros.kcal, Some(200.0));
        assert_eq!(amount_of(&nutrients, ENERGY_KJ), Some(836.8));
    }

    #[test]
    fn treats_zero_energy_as_missing() {
        let defs = definitions();
        let mut macros = Macros {
            kcal: Some(0.0),
            protein: Some(10.0),
            carbs: Some(20.0),
            fat: Some(5.0),
            ..Default::default()
        };
        let mut nutrients = Vec::new();

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(macros.kcal, Some(165.0));
        assert_eq!(amount_of(&nutrients, ENERGY_KJ), Some(690.36));
    }

    #[test]
    fn treats_zero_kilojoules_as_missing() {
        let defs = definitions();
        let mut macros = Macros {
            kcal: Some(0.0),
            protein: Some(10.0),
            carbs: Some(20.0),
            fat: Some(5.0),
            ..Default::default()
        };
        let mut nutrients = vec![nutrient(&defs, ENERGY_KJ, 0.0)];

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(macros.kcal, Some(165.0));
    }

    #[test]
    fn converts_sodium_to_salt_and_back() {
        let defs = definitions();

        let mut macros = Macros::default();
        let mut nutrients = vec![nutrient(&defs, SODIUM, 400.0)];
        standardize(&mut macros, &mut nutrients, &defs);
        assert_eq!(amount_of(&nutrients, SALT), Some(1.0));

        let mut macros = Macros::default();
        let mut nutrients = vec![nutrient(&defs, SALT, 2.0)];
        standardize(&mut macros, &mut nutrients, &defs);
        assert_eq!(amount_of(&nutrients, SODIUM), Some(800.0));
    }

    #[test]
    fn reports_both_sodium_and_salt_when_provided() {
        let defs = definitions();
        let mut macros = Macros::default();
        let mut nutrients = vec![nutrient(&defs, SODIUM, 400.0), nutrient(&defs, SALT, 2.0)];

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(nutrients.len(), 2);
        assert_eq!(amount_of(&nutrients, SALT), Some(2.0));
    }

    #[test]
    fn derives_folate_dfe_and_total() {
        let defs = definitions();
        let mut macros = Macros::default();
        let mut nutrients = vec![
            nutrient(&defs, FOLATE_FOOD, 50.0),
            nutrient(&defs, FOLIC_ACID, 30.0),
        ];

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(amount_of(&nutrients, FOLATE_TOTAL), Some(80.0));
        assert_eq!(amount_of(&nutrients, FOLATE_DFE), Some(101.0));
    }

    #[test]
    fn derives_vitamin_a_rae_from_iu() {
        let defs = definitions();
        let mut macros = Macros::default();
        let mut nutrients = vec![nutrient(&defs, VITAMIN_A_IU, 1000.0)];

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(amount_of(&nutrients, VITAMIN_A_RAE), Some(300.0));
    }

    #[test]
    fn derives_protein_from_nitrogen() {
        let defs = definitions();
        let mut macros = Macros {
            carbs: Some(10.0),
            fat: Some(2.0),
            ..Default::default()
        };
        let mut nutrients = vec![nutrient(&defs, NITROGEN, 2.0)];

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(macros.protein, Some(12.5));
        // Energy then falls back to Atwater from the derived protein.
        assert_eq!(macros.kcal, Some(12.5 * 4.0 + 10.0 * 4.0 + 2.0 * 9.0));
    }

    #[test]
    fn derives_omega_totals() {
        let defs = definitions();
        let mut macros = Macros::default();
        let mut nutrients = vec![
            nutrient(&defs, "619", 1.0),
            nutrient(&defs, "629", 0.5),
            nutrient(&defs, "621", 0.5),
            nutrient(&defs, "618", 2.0),
            nutrient(&defs, "620", 0.5),
            nutrient(&defs, "617", 3.0),
            nutrient(&defs, "630", 1.0),
        ];

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(amount_of(&nutrients, OMEGA_3), Some(2.0));
        assert_eq!(amount_of(&nutrients, OMEGA_6), Some(2.5));
        assert_eq!(amount_of(&nutrients, OMEGA_9), Some(4.0));
    }

    #[test]
    fn derives_component_totals() {
        let defs = definitions();
        let mut macros = Macros::default();
        let mut nutrients = vec![
            nutrient(&defs, "210", 1.0),
            nutrient(&defs, "211", 2.0),
            nutrient(&defs, "212", 3.0),
            nutrient(&defs, "617", 4.0),
            nutrient(&defs, "607", 5.0),
        ];

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(amount_of(&nutrients, SUGARS_TOTAL), Some(6.0));
        assert_eq!(amount_of(&nutrients, MONOUNSATURATED_FAT), Some(4.0));
        assert_eq!(amount_of(&nutrients, SATURATED_FAT), Some(5.0));
        assert!(amount_of(&nutrients, POLYUNSATURATED_FAT).is_none());
    }

    #[test]
    fn parses_serving_weight_from_labels() {
        assert_eq!(serving_grams_from_label("15 g"), Some(15.0));
        assert_eq!(serving_grams_from_label("30g"), Some(30.0));
        assert_eq!(serving_grams_from_label("1 tbsp (15 g)"), Some(15.0));
        assert_eq!(serving_grams_from_label("2 biscuits = 25gr"), Some(25.0));
        assert_eq!(serving_grams_from_label("15,5 g"), Some(15.5));
        // A volume is not a mass.
        assert_eq!(serving_grams_from_label("250 ml"), None);
        assert_eq!(serving_grams_from_label("1 portion"), None);
        assert_eq!(serving_grams_from_label(""), None);
    }

    #[test]
    fn nutrient_ids_are_descriptive_and_map_to_catalogue_ids() {
        assert_eq!(NutrientId::Sodium.key(), "sodium");
        assert_eq!(NutrientId::Sodium.catalogue_id(), "307");
        assert_eq!(NutrientId::Salt.key(), "salt");
        assert_eq!(NutrientId::Salt.catalogue_id(), "10307");
        assert_eq!(NutrientId::Omega3.key(), "omega-3");
        assert_eq!(NutrientId::Omega3.catalogue_id(), "omega-3");

        assert_eq!(NutrientId::from_key("sodium"), Some(NutrientId::Sodium));
        assert_eq!(
            NutrientId::from_catalogue_id("307"),
            Some(NutrientId::Sodium)
        );
        // A raw catalogue id is not a key: only the descriptive form is.
        assert_eq!(NutrientId::from_key("307"), None);

        assert_eq!(
            serde_json::to_value(NutrientId::VitaminARae).unwrap(),
            "vitamin-a-rae"
        );
        assert_eq!(
            serde_json::to_value(NutrientCategory::Minerals).unwrap(),
            "minerals"
        );
        assert_eq!(
            serde_json::to_value(NutrientUnit::Micrograms).unwrap(),
            "µg"
        );
        assert_eq!(
            serde_json::to_value(NutrientUnit::Kilojoules).unwrap(),
            "kj"
        );

        assert_eq!(nutrient_key("307"), "sodium");
        // Ids outside the enum still serialize as themselves.
        assert_eq!(nutrient_key("999"), "999");
    }

    #[test]
    fn reported_value_wins_over_derived_value() {
        let defs = definitions();
        let mut macros = Macros::default();
        let mut nutrients = vec![nutrient(&defs, SODIUM, 400.0), nutrient(&defs, SALT, 99.0)];

        standardize(&mut macros, &mut nutrients, &defs);

        assert_eq!(amount_of(&nutrients, SALT), Some(99.0));
        assert_eq!(nutrients.len(), 2);
    }
}
