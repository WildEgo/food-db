//! Response caching headers for the JSON API.
//!
//! Every successful response gets a strong `ETag`, a short `Cache-Control` and
//! a `Vary: Accept-Language` (the same resource is rendered per locale), so
//! repeat requests can be answered with `304 Not Modified` by clients and
//! proxies instead of touching the database again.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::Response,
};

/// How long a response may be reused. Imports change search results at runtime,
/// so this stays deliberately short.
const MAX_AGE_SECS: u32 = 60;

/// Bodies larger than this are passed through untouched (the API only serves
/// small JSON documents).
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

pub async fn cache_headers(req: Request, next: Next) -> Response {
    // Only successful reads of the ingredient endpoints are cacheable; docs
    // and schema are cheap and their URLs are not content-addressed, and a
    // mutation response must never be stored.
    if !matches!(*req.method(), Method::GET | Method::HEAD)
        || !req.uri().path().starts_with("/ingredients")
    {
        return next.run(req).await;
    }

    let if_none_match = req.headers().get(header::IF_NONE_MATCH).cloned();
    let response = next.run(req).await;

    // Only complete answers are cacheable; errors stay uncached.
    if response.status() != StatusCode::OK {
        return response;
    }

    let (mut parts, body) = response.into_parts();

    let Ok(bytes) = to_bytes(body, MAX_BODY_BYTES).await else {
        parts.status = StatusCode::INTERNAL_SERVER_ERROR;
        return Response::from_parts(parts, Body::from("response too large to cache"));
    };

    let etag = format!("\"{:016x}\"", hash(&bytes));

    let Ok(etag_value) = HeaderValue::from_str(&etag) else {
        return Response::from_parts(parts, Body::from(bytes));
    };

    parts.headers.insert(header::ETAG, etag_value);

    if let Ok(cache_control) = HeaderValue::from_str(&format!("public, max-age={MAX_AGE_SECS}")) {
        parts.headers.insert(header::CACHE_CONTROL, cache_control);
    }
    parts
        .headers
        .append(header::VARY, HeaderValue::from_static("Accept-Language"));

    if is_fresh(if_none_match.as_ref(), &etag) {
        parts.status = StatusCode::NOT_MODIFIED;
        parts.headers.remove(header::CONTENT_TYPE);
        parts.headers.remove(header::CONTENT_LENGTH);

        return Response::from_parts(parts, Body::empty());
    }

    if let Ok(length) = HeaderValue::from_str(&bytes.len().to_string()) {
        parts.headers.insert(header::CONTENT_LENGTH, length);
    }

    Response::from_parts(parts, Body::from(bytes))
}

/// `If-None-Match` matching, including weak validators.
fn is_fresh(if_none_match: Option<&HeaderValue>, etag: &str) -> bool {
    let Some(value) = if_none_match.and_then(|value| value.to_str().ok()) else {
        return false;
    };

    value.split(',').any(|candidate| {
        let candidate = candidate.trim();

        candidate == etag || candidate.strip_prefix("W/") == Some(etag)
    })
}

fn hash(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}
