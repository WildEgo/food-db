//! Translatable request text re-exported from the shared crate.

pub use db_common::i18n::{KeyedTranslation, LocalizedText};

use serde::Deserialize;
use utoipa::ToSchema;

/// `?translations=all` on list endpoints embeds every stored translation.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TranslationMode {
    All,
}
