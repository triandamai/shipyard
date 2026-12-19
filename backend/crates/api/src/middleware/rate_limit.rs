use std::net::IpAddr;
use std::num::NonZeroU32;
use std::sync::Arc;

use axum::{
    extract::{ConnectInfo, Extension, Request},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use governor::{DefaultKeyedRateLimiter, Quota, RateLimiter};
use shipyard_common::types::ApiResponse;

/// Shared per-IP rate limiter backed by DashMap.
pub type SharedRateLimiter = Arc<DefaultKeyedRateLimiter<IpAddr>>;

/// Create a new rate limiter: 300 requests per minute per IP.
pub fn make_rate_limiter() -> SharedRateLimiter {
    let quota = Quota::per_minute(NonZeroU32::new(300).expect("quota > 0"));
    Arc::new(RateLimiter::keyed(quota))
}

/// Tighter rate limiter for auth endpoints: 10 requests per minute per IP.
/// Apply to /auth/login and /auth/register to slow credential brute-force.
pub fn make_auth_rate_limiter() -> SharedRateLimiter {
    let quota = Quota::per_minute(NonZeroU32::new(10).expect("quota > 0"));
    Arc::new(RateLimiter::keyed(quota))
}

/// Paths the limiter never counts. They serve pages Traefik shows in front of
/// user apps (the dormant page and branded error pages), so their traffic
/// arrives from Traefik's IP and would otherwise share one bucket with the
/// dashboard API and turn into 429 JSON instead of the page.
pub fn is_exempt(path: &str) -> bool {
    path == "/_dormant"
        || path.starts_with("/_errors/")
        || path == "/internal/node-metrics"
        || path == "/api/internal/node-metrics"
        || path == "/internal/mqtt/auth"
}

/// Axum middleware: rejects requests from IPs that exceed the rate limit.
pub async fn rate_limit(
    ConnectInfo(addr): ConnectInfo<std::net::SocketAddr>,
    Extension(limiter): Extension<SharedRateLimiter>,
    req: Request,
    next: Next,
) -> Response {
    if is_exempt(req.uri().path()) {
        return next.run(req).await;
    }
    let ip = addr.ip();

    if limiter.check_key(&ip).is_err() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(ApiResponse::<()>::err(
                "RATE_LIMITED",
                "Too many requests. Please slow down.",
            )),
        )
            .into_response();
    }

    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dormant_and_error_pages_are_exempt() {
        assert!(is_exempt("/_dormant"));
        assert!(is_exempt("/_errors/503.html"));
        assert!(is_exempt("/internal/node-metrics"));
        assert!(is_exempt("/api/internal/node-metrics"));
        assert!(is_exempt("/internal/mqtt/auth"));
        assert!(!is_exempt("/api/projects"));
        assert!(!is_exempt("/_dormantx"));
        assert!(!is_exempt("/health"));
    }
}
