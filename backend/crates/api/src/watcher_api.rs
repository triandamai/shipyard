//! Superadmin HTTP + SSE endpoints exposing `shipyard-watcher` status, history, and live stream.

use std::convert::Infallible;
use std::time::Duration;

use async_stream::stream;
use axum::{
    extract::{Query, State},
    response::sse::{Event, KeepAlive, Sse},
    routing::get,
    Json, Router,
};
use futures::stream::Stream;
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;

use shipyard_common::types::ApiResponse;
use shipyard_watcher::{EventFilter, WatchEvent, WatcherStatus};

use crate::admin::require_superadmin;
use crate::auth::AuthUser;
use crate::error::ApiAppError;
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct WatcherQuery {
    /// Comma-separated event patterns (e.g. `deployment.*,resource.*` or `*`).
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

fn default_limit() -> usize {
    100
}

fn build_filter(pattern: Option<&str>) -> EventFilter {
    match pattern {
        Some(raw) if !raw.trim().is_empty() => {
            let parts: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            EventFilter::patterns(parts)
        }
        _ => EventFilter::all(),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/status", get(get_status))
        .route("/events", get(list_events))
        .route("/stream", get(stream_events))
}

/// GET /admin/watcher/status
async fn get_status(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<WatcherStatus>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    Ok(Json(ApiResponse::ok(state.watcher.status())))
}

/// GET /admin/watcher/events?pattern=&limit=
async fn list_events(
    auth: AuthUser,
    Query(q): Query<WatcherQuery>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<WatchEvent>>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    let filter = build_filter(q.pattern.as_deref());
    let events = state.watcher.recent(&filter, q.limit.clamp(1, 500)).await;
    Ok(Json(ApiResponse::ok(events)))
}

/// GET /admin/watcher/stream?pattern=
async fn stream_events(
    auth: AuthUser,
    Query(q): Query<WatcherQuery>,
    State(state): State<AppState>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiAppError> {
    require_superadmin(&state.db, auth.user_id).await?;
    let filter = build_filter(q.pattern.as_deref());
    let mut rx = state.watcher.subscribe();

    let sse_stream = stream! {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if filter.matches(&ev) {
                        if let Ok(data) = serde_json::to_string(&ev) {
                            yield Ok(Event::default().event(ev.event_type.clone()).data(data));
                        }
                    }
                }
                Err(RecvError::Lagged(skipped)) => {
                    tracing::debug!(skipped, "SSE watcher stream lagged");
                    continue;
                }
                Err(RecvError::Closed) => break,
            }
        }
    };

    Ok(Sse::new(sse_stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}
