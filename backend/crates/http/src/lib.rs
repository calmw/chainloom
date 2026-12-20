//! Shared HTTP helpers for Chainloom services.
use axum::http::{HeaderValue, Method};
use tower_http::cors::{AllowHeaders, AllowOrigin, CorsLayer};

/// `CORS_ALLOW_ORIGINS`: unset, empty, or `*` allows any origin. Otherwise a comma-separated list.
pub fn cors_layer(methods: &[Method]) -> CorsLayer {
    CorsLayer::new()
        .allow_origin(allow_origin())
        .allow_methods(methods.to_vec())
        .allow_headers(AllowHeaders::any())
}

fn allow_origin() -> AllowOrigin {
    let raw = std::env::var("CORS_ALLOW_ORIGINS").unwrap_or_default();
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return AllowOrigin::any();
    }
    let origins: Vec<HeaderValue> = trimmed
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .filter_map(|part| HeaderValue::from_str(part).ok())
        .collect();
    if origins.is_empty() {
        AllowOrigin::any()
    } else {
        AllowOrigin::list(origins)
    }
}
