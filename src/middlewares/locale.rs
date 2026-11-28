use std::convert::Infallible;

use axum::{
    extract::{FromRequestParts, Request},
    http::{header, request::Parts},
    middleware::Next,
    response::Response,
};

const SUPPORTED: &[&str] = &["en", "pt", "es", "fr"];
const DEFAULT: &str = "en";

/// Locale resolved from the `Accept-Language` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Locale(pub &'static str);

impl Locale {
    pub fn as_str(&self) -> &'static str {
        self.0
    }
}

impl Default for Locale {
    fn default() -> Self {
        Locale(DEFAULT)
    }
}

/// Middleware: resolves the locale and stores it in request extensions.
pub async fn locale_middleware(mut req: Request, next: Next) -> Response {
    let locale = req
        .headers()
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_accept_language)
        .unwrap_or_default();

    req.extensions_mut().insert(locale);
    next.run(req).await
}

/// Extractor: use `locale: Locale` as a handler argument.
impl<S> FromRequestParts<S> for Locale
where
    S: Send + Sync,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(parts
            .extensions
            .get::<Locale>()
            .copied()
            .unwrap_or_default())
    }
}

/// Picks the highest-q supported language, e.g. "pt-PT,pt;q=0.9,en;q=0.8" -> "pt".
fn parse_accept_language(value: &str) -> Option<Locale> {
    let mut candidates: Vec<(&str, f32)> = value
        .split(',')
        .filter_map(|part| {
            let mut it = part.trim().split(';');
            let tag = it.next()?.trim();
            if tag.is_empty() || tag == "*" {
                return None;
            }
            let q = it
                .find_map(|p| p.trim().strip_prefix("q="))
                .and_then(|q| q.trim().parse::<f32>().ok())
                .unwrap_or(1.0);
            (q > 0.0).then_some((tag, q))
        })
        .collect();

    // Stable sort: header order breaks ties.
    candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    candidates.into_iter().find_map(|(tag, _)| {
        let primary = tag.split(['-', '_']).next()?.to_ascii_lowercase();
        SUPPORTED
            .iter()
            .copied()
            .find(|l| *l == primary)
            .map(Locale)
    })
}
