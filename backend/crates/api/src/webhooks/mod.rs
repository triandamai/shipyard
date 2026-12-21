//! Webhook receivers for Git providers.
//!
//! Routes (no auth — the token in the URL is the authentication mechanism),
//! mounted under `/api`:
//!
//!   POST /api/webhooks/github/:service_id/:token
//!   POST /api/webhooks/gitlab/:service_id/:token
//!   POST /api/webhooks/gitea/:service_id/:token
//!   POST /api/webhooks/deploy/:service_id/:token   — provider-agnostic, no payload
//!
//! On a matching push event the handler triggers a deployment for the service,
//! identical to `POST /projects/:project_id/services/:service_id/deploy`.

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;
use std::sync::Arc;
use uuid::Uuid;

use shipyard_common::error::AppError;
use shipyard_common::types::ApiResponse;
use shipyard_engine::DeploymentEngine;

use crate::error::ApiAppError;
use crate::AppState;

// ─── Router ───────────────────────────────────────────────────────────────────

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/github/:service_id/:token", post(github_webhook))
        .route("/gitlab/:service_id/:token", post(gitlab_webhook))
        .route("/gitea/:service_id/:token", post(gitea_webhook))
        // Provider-agnostic deploy trigger — for CI to call after pushing an image.
        .route("/deploy/:service_id/:token", post(deploy_webhook))
        // Edge function group webhooks
        .route("/github/fn/:group_id/:token", post(github_fn_webhook))
        .route("/gitlab/fn/:group_id/:token", post(gitlab_fn_webhook))
}

// ─── Simple Glob Matcher ───────────────────────────────────────────────────────

fn matches_pattern(pattern: &str, text: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if pattern.starts_with('*') && pattern.ends_with('*') {
        let sub = &pattern[1..pattern.len() - 1];
        return text.contains(sub);
    } else if pattern.starts_with('*') {
        let sub = &pattern[1..];
        return text.ends_with(sub);
    } else if pattern.ends_with('*') {
        let sub = &pattern[..pattern.len() - 1];
        return text.starts_with(sub);
    }
    if let Some(star_idx) = pattern.find('*') {
        let prefix = &pattern[..star_idx];
        let suffix = &pattern[star_idx + 1..];
        return text.starts_with(prefix) && text.ends_with(suffix) && text.len() >= (prefix.len() + suffix.len());
    }
    pattern == text
}

// ─── GitHub ───────────────────────────────────────────────────────────────────

/// POST /webhooks/github/:service_id/:token
async fn github_webhook(
    Path((service_id, token)): Path<(Uuid, String)>,
    Query(query): Query<DeployWebhookParams>,
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    // 1. Load webhook token from service_envs
    let webhook_secret = load_webhook_token(&state, service_id).await?;

    // 2. Verify token in URL
    if token != webhook_secret {
        return Err(ApiAppError(AppError::Unauthorized(
            "Invalid webhook token".to_string(),
        )));
    }

    // 3. Optional HMAC-SHA256 signature verification (X-Hub-Signature-256)
    let sig_header = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok());

    if !verify_github_signature(&webhook_secret, &body, sig_header) {
        return Err(ApiAppError(AppError::Unauthorized(
            "Webhook signature verification failed".to_string(),
        )));
    }

    // 4. Parse the payload
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let payload: serde_json::Value = if content_type.contains("application/x-www-form-urlencoded") {
        let body_str = String::from_utf8(body.to_vec())
            .map_err(|_| ApiAppError(AppError::BadRequest("webhook body is not valid UTF-8".to_string())))?;
        let json_str = body_str
            .split('&')
            .find_map(|part| {
                let (k, v) = part.split_once('=')?;
                if urlencoding::decode(k).ok()?.as_ref() == "payload" {
                    urlencoding::decode(&v.replace('+', " ")).ok().map(|s| s.into_owned())
                } else {
                    None
                }
            })
            .ok_or_else(|| ApiAppError(AppError::BadRequest("missing payload field in form-encoded webhook body".to_string())))?;
        serde_json::from_str(&json_str)
            .map_err(|e| ApiAppError(AppError::BadRequest(format!("invalid JSON in form payload: {}", e))))?
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiAppError(AppError::BadRequest(format!("invalid JSON: {}", e))))?
    };

    let event_type_opt = headers.get("x-github-event").and_then(|v| v.to_str().ok());

    let svc_row: Option<(String, String, bool, String, Option<String>, Option<String>)> = sqlx::query_as::<_, (String, String, bool, String, Option<String>, Option<String>)>(
        "SELECT type::text, git_branch, auto_deploy, git_deploy_strategy, git_deploy_branch, git_deploy_tag_pattern FROM services WHERE id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (service_type, services_git_branch, auto_deploy, svc_strategy, svc_git_deploy_branch, svc_git_deploy_tag_pattern) = match svc_row {
        Some(row) => row,
        None => return Err(ApiAppError(AppError::NotFound(format!("Service '{}' not found", service_id)))),
    };

    let (strategy, git_deploy_branch, git_deploy_tag_pattern) = if service_type == "static" {
        let static_row = sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
            "SELECT git_deploy_strategy, git_deploy_branch, git_deploy_tag_pattern
             FROM static_site_configs WHERE service_id = $1",
        )
        .bind(service_id)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        match static_row {
            Some(row) => row,
            None => ("push".to_string(), None, None),
        }
    } else {
        (svc_strategy, svc_git_deploy_branch, svc_git_deploy_tag_pattern)
    };

    let target_branch = git_deploy_branch.as_deref().unwrap_or(&services_git_branch);
    let is_image_service = !matches!(service_type.as_str(), "git" | "static");

    if event_type_opt.is_none() {
        // Manual trigger (copied URL, curl, GitHub Actions, etc.)
        if is_image_service {
            let deploy_payload: DeployWebhookPayload = serde_json::from_value(payload.clone())
                .unwrap_or_else(|_| parse_deploy_webhook_body(&body));
            let req_tag = normalize_webhook_tag(
                deploy_payload
                    .tag
                    .as_deref()
                    .or(deploy_payload.version.as_deref())
                    .or(deploy_payload.image_tag.as_deref())
                    .or_else(|| deploy_payload.push_data.as_ref().and_then(|pd| pd.tag.as_deref()))
                    .or(deploy_payload.r#ref.as_deref())
                    .or(query.tag.as_deref())
                    .or(query.version.as_deref())
                    .or(query.image_tag.as_deref()),
            );
            let req_image = deploy_payload
                .image
                .or(query.image)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            if req_tag.is_some() || req_image.is_some() {
                let _ = apply_webhook_image_override(
                    &state,
                    service_id,
                    req_image.as_deref(),
                    req_tag.as_deref(),
                )
                .await?;
                let source_ref = req_tag
                    .or(req_image)
                    .unwrap_or_else(|| target_branch.to_string());
                return trigger_deploy(&state, service_id, &source_ref).await;
            }
        }

        let pushed_ref = payload.get("ref").and_then(|v| v.as_str()).unwrap_or_default();
        let target = if pushed_ref.is_empty() {
            target_branch
        } else {
            branch_from_ref(pushed_ref)
        };
        return trigger_deploy(&state, service_id, target).await;
    }

    let event_type = event_type_opt.unwrap_or("push");

    if !auto_deploy {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "message": "auto-deploy disabled for this service",
        }))));
    }

    match strategy.as_str() {
        "push" => {
            if event_type != "push" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "message": "ignored event type (expected push strategy)",
                }))));
            }
            let pushed_ref = payload.get("ref").and_then(|v| v.as_str()).unwrap_or_default();
            if pushed_ref.starts_with("refs/tags/") {
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "message": "ignored non-branch push",
                }))));
            }
            let pushed_branch = branch_from_ref(pushed_ref);
            if pushed_branch != target_branch {
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "message": "branch mismatch",
                    "pushed": pushed_branch,
                    "target": target_branch,
                }))));
            }
            trigger_deploy(&state, service_id, target_branch).await
        }
        "tag" => {
            if event_type != "push" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "message": "ignored event type (expected push for tag strategy)",
                }))));
            }
            let pushed_ref = payload.get("ref").and_then(|v| v.as_str()).unwrap_or_default();
            if !pushed_ref.starts_with("refs/tags/") {
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "message": "ignored non-tag push",
                }))));
            }
            let tag_name = pushed_ref.strip_prefix("refs/tags/").unwrap_or(pushed_ref);
            if let Some(pattern) = &git_deploy_tag_pattern {
                if !matches_pattern(pattern, tag_name) {
                    return Ok(Json(ApiResponse::ok(serde_json::json!({
                        "message": "tag pattern mismatch",
                        "tag": tag_name,
                        "pattern": pattern,
                    }))));
                }
            }
            if is_image_service {
                let _ = apply_webhook_image_override(&state, service_id, None, Some(tag_name)).await?;
            }
            trigger_deploy(&state, service_id, tag_name).await
        }
        "pull_request" => {
            if event_type != "pull_request" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "message": "ignored event type (expected pull_request)",
                }))));
            }
            let action = payload.get("action").and_then(|v| v.as_str()).unwrap_or_default();
            let merged = payload.get("pull_request").and_then(|pr| pr.get("merged")).and_then(|m| m.as_bool()).unwrap_or(false);
            if action != "closed" || !merged {
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "message": "ignored pull request event (must be closed and merged)",
                    "action": action,
                    "merged": merged,
                }))));
            }
            let base_ref = payload
                .get("pull_request")
                .and_then(|pr| pr.get("base"))
                .and_then(|b| b.get("ref"))
                .and_then(|r| r.as_str())
                .unwrap_or_default();
            
            if base_ref != target_branch {
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "message": "pull request target branch mismatch",
                    "base_ref": base_ref,
                    "target": target_branch,
                }))));
            }
            
            let merge_sha = payload
                .get("pull_request")
                .and_then(|pr| pr.get("merge_commit_sha"))
                .and_then(|s| s.as_str())
                .unwrap_or(target_branch);

            trigger_deploy(&state, service_id, merge_sha).await
        }
        _ => {
            let pushed_ref = payload.get("ref").and_then(|v| v.as_str()).unwrap_or_default();
            let pushed_branch = branch_from_ref(pushed_ref);
            if pushed_branch != target_branch {
                return Ok(Json(ApiResponse::ok(serde_json::json!({
                    "message": "branch mismatch (unknown strategy fallback)",
                    "pushed": pushed_branch,
                    "target": target_branch,
                }))));
            }
            trigger_deploy(&state, service_id, target_branch).await
        }
    }
}

// ─── GitLab ───────────────────────────────────────────────────────────────────

/// POST /webhooks/gitlab/:service_id/:token
async fn gitlab_webhook(
    Path((service_id, token)): Path<(Uuid, String)>,
    State(state): State<AppState>,
    _headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    let webhook_secret = load_webhook_token(&state, service_id).await?;

    if token != webhook_secret {
        return Err(ApiAppError(AppError::Unauthorized(
            "Invalid webhook token".to_string(),
        )));
    }

    let payload: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| ApiAppError(AppError::BadRequest(format!("invalid JSON: {}", e))))?;

    let kind = payload
        .get("object_kind")
        .and_then(|v| v.as_str())
        .unwrap_or_default();

    if kind != "push" {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "message": "ignored non-push event",
            "object_kind": kind,
        }))));
    }

    let pushed_ref = payload
        .get("ref")
        .and_then(|v| v.as_str())
        .unwrap_or_default();

    let pushed_branch = branch_from_ref(pushed_ref);

    let svc_row: Option<(String, bool)> = sqlx::query_as::<_, (String, bool)>(
        "SELECT git_branch, auto_deploy FROM services WHERE id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (configured_branch, auto_deploy) = match svc_row {
        Some(row) => row,
        None => return Err(ApiAppError(AppError::NotFound(format!("Service '{}' not found", service_id)))),
    };

    if !auto_deploy {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "message": "auto-deploy disabled for this service",
        }))));
    }

    if configured_branch != pushed_branch {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "message": "push ignored: branch mismatch",
            "pushed": pushed_branch,
            "configured": configured_branch,
        }))));
    }

    trigger_deploy(&state, service_id, pushed_branch).await
}

// ─── Gitea ────────────────────────────────────────────────────────────────────

/// POST /webhooks/gitea/:service_id/:token
async fn gitea_webhook(
    Path((service_id, token)): Path<(Uuid, String)>,
    State(state): State<AppState>,
    _headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    let webhook_secret = load_webhook_token(&state, service_id).await?;

    if token != webhook_secret {
        return Err(ApiAppError(AppError::Unauthorized(
            "Invalid webhook token".to_string(),
        )));
    }

    let payload: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| ApiAppError(AppError::BadRequest(format!("invalid JSON: {}", e))))?;

    let pushed_ref = payload
        .get("ref")
        .and_then(|v| v.as_str())
        .unwrap_or_default();

    let pushed_branch = branch_from_ref(pushed_ref);

    let svc_row: Option<(String, bool)> = sqlx::query_as::<_, (String, bool)>(
        "SELECT git_branch, auto_deploy FROM services WHERE id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (configured_branch, auto_deploy) = match svc_row {
        Some(row) => row,
        None => return Err(ApiAppError(AppError::NotFound(format!("Service '{}' not found", service_id)))),
    };

    if !auto_deploy {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "message": "auto-deploy disabled for this service",
        }))));
    }

    if configured_branch != pushed_branch {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "message": "push ignored: branch mismatch",
            "pushed": pushed_branch,
            "configured": configured_branch,
        }))));
    }

    trigger_deploy(&state, service_id, pushed_branch).await
}

#[derive(Debug, Default, Deserialize)]
pub struct DeployWebhookParams {
    pub tag: Option<String>,
    pub version: Option<String>,
    pub image_tag: Option<String>,
    pub image: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DockerHubPushData {
    pub tag: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DeployWebhookPayload {
    pub tag: Option<String>,
    pub version: Option<String>,
    pub image_tag: Option<String>,
    pub image: Option<String>,
    #[serde(rename = "ref")]
    pub r#ref: Option<String>,
    pub push_data: Option<DockerHubPushData>,
}

pub fn normalize_webhook_tag(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.strip_prefix("refs/tags/").unwrap_or(trimmed).trim();
    (!normalized.is_empty()).then(|| normalized.to_string())
}

pub fn parse_deploy_webhook_body(body: &[u8]) -> DeployWebhookPayload {
    if body.is_empty() {
        return DeployWebhookPayload::default();
    }
    if let Ok(parsed) = serde_json::from_slice::<DeployWebhookPayload>(body) {
        return parsed;
    }
    let mut payload = DeployWebhookPayload::default();
    if let Ok(text) = std::str::from_utf8(body) {
        for part in text.split('&') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let key = urlencoding::decode(k).ok().map(|s| s.into_owned()).unwrap_or_default();
            let val = urlencoding::decode(&v.replace('+', " "))
                .ok()
                .map(|s| s.into_owned())
                .unwrap_or_default();
            if val.trim().is_empty() {
                continue;
            }
            match key.as_str() {
                "tag" => payload.tag = Some(val),
                "version" => payload.version = Some(val),
                "image_tag" => payload.image_tag = Some(val),
                "image" => payload.image = Some(val),
                "ref" => payload.r#ref = Some(val),
                _ => {}
            }
        }
    }
    payload
}

pub fn extract_image_tag(image_ref: &str) -> Option<&str> {
    let without_digest = image_ref.split('@').next().unwrap_or(image_ref);
    let last_slash = without_digest.rfind('/').unwrap_or(0);
    without_digest[last_slash..]
        .rfind(':')
        .map(|offset| &without_digest[last_slash + offset + 1..])
        .filter(|t| !t.is_empty())
}

pub async fn apply_webhook_image_override(
    state: &AppState,
    service_id: Uuid,
    req_image: Option<&str>,
    req_tag: Option<&str>,
) -> Result<Option<String>, ApiAppError> {
    let normalized_tag = normalize_webhook_tag(req_tag);
    let normalized_image = req_image.map(str::trim).filter(|s| !s.is_empty());

    let svc_row: Option<(String, Uuid, Uuid)> = sqlx::query_as(
        "SELECT COALESCE(s.image, ''), s.project_id, p.org_id
         FROM services s
         JOIN projects p ON p.id = s.project_id
         WHERE s.id = $1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let (current_image, project_id, org_id) = match svc_row {
        Some(row) => row,
        None => {
            return Err(ApiAppError(AppError::NotFound(format!(
                "Service '{service_id}' not found"
            ))));
        }
    };

    // Resolve base image from services.image, else __IMAGE__ env var, else service_artifact_sources.
    let mut base_image = current_image.trim().to_string();
    if base_image.is_empty() {
        if let Ok(Some((stored_img,))) = sqlx::query_as::<_, (String,)>(
            "SELECT value_encrypted FROM service_envs WHERE service_id = $1 AND key = '__IMAGE__'",
        )
        .bind(service_id)
        .fetch_optional(&state.db)
        .await
        {
            let plain = shipyard_common::crypto::decrypt_or_passthrough(
                &state.config.auth.secret_key,
                &stored_img,
            );
            if !plain.trim().is_empty() {
                base_image = plain.trim().to_string();
            }
        }
    }
    if base_image.is_empty() {
        if let Ok(Some((ns_slug, repo, tag))) = sqlx::query_as::<_, (String, String, String)>(
            "SELECT rn.slug, sas.repo, sas.tag
             FROM service_artifact_sources sas
             JOIN registry_namespaces rn ON rn.id = sas.namespace_id
             WHERE sas.service_id = $1",
        )
        .bind(service_id)
        .fetch_optional(&state.db)
        .await
        {
            let host = state.config.registry.hostname.trim().trim_end_matches('/');
            base_image = if host.is_empty() {
                format!("{ns_slug}/{repo}:{tag}")
            } else {
                format!("{host}/{ns_slug}/{repo}:{tag}")
            };
        }
    }

    let updated_image = update_image_tag(&base_image, normalized_image, normalized_tag.as_deref());

    if let Some(ref new_img) = updated_image {
        sqlx::query("UPDATE services SET image = $1, updated_at = NOW() WHERE id = $2")
            .bind(new_img)
            .bind(service_id)
            .execute(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        let _ = sqlx::query(
            "UPDATE service_envs SET value_encrypted = $1 WHERE service_id = $2 AND key = '__IMAGE__'",
        )
        .bind(new_img)
        .bind(service_id)
        .execute(&state.db)
        .await;

        let extracted_tag = normalized_tag
            .as_deref()
            .or_else(|| extract_image_tag(new_img));
        if let Some(tag) = extracted_tag {
            let _ = sqlx::query(
                "UPDATE service_artifact_sources SET tag = $1, updated_at = NOW() WHERE service_id = $2",
            )
            .bind(tag)
            .bind(service_id)
            .execute(&state.db)
            .await;
        }

        let topic = shipyard_mqtt::topics::topology(org_id, project_id);
        let payload = shipyard_common::types::MqttPayload::new("service.updated")
            .with_meta(serde_json::json!({
                "service_id": service_id,
                "image": new_img,
            }));
        state.mqtt.publish_status(&topic, &payload).await.ok();
    } else if let Some(ref tag) = normalized_tag {
        let _ = sqlx::query(
            "UPDATE service_artifact_sources SET tag = $1, updated_at = NOW() WHERE service_id = $2",
        )
        .bind(tag)
        .bind(service_id)
        .execute(&state.db)
        .await;
    }

    Ok(updated_image)
}

/// Resolves the updated image string.
///
/// If `new_image` is provided (e.g. "ghcr.io/org/app:v1.2.3"), it takes precedence.
/// If `new_tag` is provided and `current_image` is present (e.g. "nginx:alpine", "myorg/app:latest", "localhost:5000/app:v1"):
/// it replaces the tag part while keeping the repository/host base intact.
/// If `current_image` is empty and only `new_tag` is provided, it returns None.
pub fn update_image_tag(current_image: &str, new_image: Option<&str>, new_tag: Option<&str>) -> Option<String> {
    if let Some(img) = new_image.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        return Some(img.to_string());
    }

    let tag = new_tag.map(|s| s.trim()).filter(|s| !s.is_empty())?;
    let trimmed_current = current_image.trim();
    if trimmed_current.is_empty() {
        return None;
    }

    // Strip any digest suffix (`@sha256:...`) first, then replace the tag part.
    // Docker image formats can have host:port, e.g. "localhost:5000/repo:tag",
    // "myorg/repo@sha256:...", or "repo". We only strip a colon after the last slash.
    let without_digest = trimmed_current.split('@').next().unwrap_or(trimmed_current);
    let base = match without_digest.rfind('/') {
        Some(slash_pos) => {
            let after_slash = &without_digest[slash_pos..];
            match after_slash.rfind(':') {
                Some(colon_offset) => &without_digest[..slash_pos + colon_offset],
                None => without_digest,
            }
        }
        None => match without_digest.rfind(':') {
            Some(colon_pos) => &without_digest[..colon_pos],
            None => without_digest,
        },
    };

    Some(format!("{base}:{tag}"))
}

/// POST /api/webhooks/deploy/:service_id/:token
///
/// Provider-agnostic deployment trigger for CI/CD pipelines (e.g. GitHub Actions,
/// GitLab CI, Docker Hub webhooks, or curl).
///
/// Supports updating the service's image tag on each trigger:
/// - Query parameter: `?tag=v1.2.3` or `?image=myorg/app:v1.2.3`
/// - JSON body: `{"tag": "v1.2.3"}` or `{"image": "myorg/app:v1.2.3"}` (also supports Docker Hub `push_data.tag`)
///
/// If a tag or image is supplied:
/// - The service's `image` configuration is updated.
/// - If internal registry artifacts are used, `service_artifact_sources.tag` is updated.
/// - The deployment's `source_ref` is set to the provided tag/image for tracking.
async fn deploy_webhook(
    Path((service_id, token)): Path<(Uuid, String)>,
    Query(query): Query<DeployWebhookParams>,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    let webhook_secret = load_webhook_token(&state, service_id).await?;

    if token != webhook_secret {
        return Err(ApiAppError(AppError::Unauthorized(
            "Invalid webhook token".to_string(),
        )));
    }

    // Parse optional JSON or form-encoded body if provided
    let payload = parse_deploy_webhook_body(&body);

    // Extract tag/image from payload (takes precedence) or query params
    let req_tag = normalize_webhook_tag(
        payload
            .tag
            .as_deref()
            .or(payload.version.as_deref())
            .or(payload.image_tag.as_deref())
            .or_else(|| payload.push_data.as_ref().and_then(|pd| pd.tag.as_deref()))
            .or(payload.r#ref.as_deref())
            .or(query.tag.as_deref())
            .or(query.version.as_deref())
            .or(query.image_tag.as_deref()),
    );

    let req_image = payload
        .image
        .or(query.image)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let updated_image = apply_webhook_image_override(
        &state,
        service_id,
        req_image.as_deref(),
        req_tag.as_deref(),
    )
    .await?;

    // Determine source_ref for deployment tracking
    let source_ref = if let Some(ref tag) = req_tag {
        tag.clone()
    } else if let Some(ref img) = req_image {
        img.clone()
    } else {
        "deploy-webhook".to_string()
    };

    let queued = shipyard_registry::deploy_hook::enqueue_service_deploy(
        &state.db,
        service_id,
        "webhook",
        &source_ref,
    )
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let mut resp = serde_json::json!({
        "source_ref": source_ref,
    });
    if let Some(ref img) = updated_image {
        resp["image"] = serde_json::json!(img);
    }
    if let Some(ref tag) = req_tag {
        resp["tag"] = serde_json::json!(tag);
    }

    match queued {
        Some(deployment_id) => {
            resp["message"] = serde_json::json!("deployment queued");
            resp["deployment_id"] = serde_json::json!(deployment_id);
            Ok(Json(ApiResponse::ok(resp)))
        }
        None => {
            resp["message"] = serde_json::json!("a deployment is already queued or running for this service");
            Ok(Json(ApiResponse::ok(resp)))
        }
    }
}

// ─── Shared logic ─────────────────────────────────────────────────────────────

fn branch_from_ref(git_ref: &str) -> &str {
    git_ref
        .strip_prefix("refs/heads/")
        .unwrap_or(git_ref)
}

async fn load_webhook_token(state: &AppState, service_id: Uuid) -> Result<String, ApiAppError> {
    let row = sqlx::query_as::<_, (String,)>(
        "SELECT value_encrypted FROM service_envs
         WHERE service_id = $1 AND key = '__WEBHOOK_TOKEN__'
         LIMIT 1",
    )
    .bind(service_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let stored = row.map(|(v,)| v).ok_or_else(|| {
        ApiAppError(AppError::NotFound(format!(
            "No webhook token configured for service '{service_id}'"
        )))
    })?;

    Ok(shipyard_common::crypto::decrypt_or_passthrough(
        &state.config.auth.secret_key,
        &stored,
    ))
}

async fn trigger_deploy(
    state: &AppState,
    service_id: Uuid,
    source_ref: &str,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    let source_ref = source_ref.to_string();

    let max_parallel = sqlx::query_as::<_, (String,)>(
        "SELECT value::text FROM system_config WHERE key = 'max_parallel_deployments'",
    )
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .and_then(|(v,)| v.trim_matches('"').parse::<i64>().ok())
    .unwrap_or(2);

    let mut is_queued = false;
    if max_parallel > 0 {
        let running: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM deployments WHERE status = 'running'::deployment_status",
        )
        .fetch_one(&state.db)
        .await
        .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

        if running.0 >= max_parallel {
            is_queued = true;
        }
    }

    let deployment_id = uuid::Uuid::now_v7();
    let status = if is_queued { "queued" } else { "running" };

    sqlx::query(
        "INSERT INTO deployments (id, service_id, triggered_by, source_ref, status, created_at)
         VALUES ($1, $2, 'webhook', $3, $4::deployment_status, NOW())",
    )
    .bind(deployment_id)
    .bind(service_id)
    .bind(&source_ref)
    .bind(status)
    .execute(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    if is_queued {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "message": "webhook deployment queued",
            "deployment_id": deployment_id,
        }))));
    }

    let engine = DeploymentEngine::new(
        Arc::clone(&state.docker),
        state.db.clone(),
        Arc::clone(&state.mqtt),
        state.config.docker.label_prefix.clone(),
        state.config.traefik.network.clone(),
        state.config.auth.secret_key.clone(),
        state.config.docker.port_proxy,
        state.config.data_dir.clone(),
        state.config.static_server.retention_versions,
    ).with_registry(shipyard_registry::push::ArtifactPusher::new(
        state.db.clone(),
        Arc::clone(&state.registry_storage),
    ))
    .with_registry_hostname(state.config.registry.hostname.clone());

    let webhook_notify = Arc::clone(&state.swarm_sync_trigger);
    let source_ref_cp = source_ref.clone();
    tokio::spawn(async move {
        if let Err(e) = engine.deploy(deployment_id, service_id, "webhook", &source_ref_cp).await {
            tracing::error!(
                service_id = %service_id,
                deployment_id = %deployment_id,
                error = %e,
                "webhook-triggered deployment failed"
            );
        }
        webhook_notify.notify_one();
    });

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "deployment triggered",
        "service_id": service_id,
        "ref": source_ref,
    }))))
}

pub fn verify_github_signature(secret: &str, body: &[u8], signature: Option<&str>) -> bool {
    let sig_str = match signature {
        Some(s) => s,
        None => return true,
    };

    let expected_hex = match sig_str.strip_prefix("sha256=") {
        Some(h) => h,
        None => return false,
    };

    let expected_bytes = match hex::decode(expected_hex) {
        Ok(b) => b,
        Err(_) => return false,
    };

    type HmacSha256 = Hmac<Sha256>;

    let mut mac = match HmacSha256::new_from_slice(secret.as_bytes()) {
        Ok(m) => m,
        Err(_) => return false,
    };
    mac.update(body);

    mac.verify_slice(&expected_bytes).is_ok()
}

// ─── Edge function group webhooks ─────────────────────────────────────────────

/// POST /webhooks/github/fn/:group_id/:token
async fn github_fn_webhook(
    Path((group_id, token)): Path<(Uuid, String)>,
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    let group = load_fn_group(&state, group_id, &token).await?;

    let sig = headers.get("x-hub-signature-256").and_then(|v| v.to_str().ok());
    if !verify_github_signature(&group.webhook_secret, &body, sig) {
        return Err(ApiAppError(AppError::Unauthorized("signature mismatch".into())));
    }

    if !group.auto_deploy {
        return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "auto-deploy disabled" }))));
    }

    let event = headers.get("x-github-event").and_then(|v| v.to_str().ok()).unwrap_or("");

    let payload: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| ApiAppError(AppError::BadRequest(format!("invalid JSON: {e}"))))?;

    let commit_sha = match group.deploy_strategy.as_str() {
        "push" => {
            if event != "push" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored event (expected push)" }))));
            }
            let pushed_ref = payload["ref"].as_str().unwrap_or("");
            if pushed_ref.starts_with("refs/tags/") {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored tag push" }))));
            }
            let pushed_branch = pushed_ref.strip_prefix("refs/heads/").unwrap_or(pushed_ref);
            if pushed_branch != group.branch {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "branch not tracked" }))));
            }
            payload["after"].as_str().unwrap_or("").to_string()
        }
        "tag" => {
            if event != "push" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored event (expected push for tag)" }))));
            }
            let pushed_ref = payload["ref"].as_str().unwrap_or("");
            if !pushed_ref.starts_with("refs/tags/") {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored non-tag push" }))));
            }
            let tag = pushed_ref.strip_prefix("refs/tags/").unwrap_or(pushed_ref);
            if let Some(pattern) = &group.deploy_tag_pattern {
                if !matches_pattern(pattern, tag) {
                    return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "tag pattern mismatch" }))));
                }
            }
            payload["after"].as_str().unwrap_or("").to_string()
        }
        "pull_request" => {
            if event != "pull_request" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored event (expected pull_request)" }))));
            }
            let action = payload["action"].as_str().unwrap_or("");
            let merged = payload["pull_request"]["merged"].as_bool().unwrap_or(false);
            if action != "closed" || !merged {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored (must be closed+merged)" }))));
            }
            let base_ref = payload["pull_request"]["base"]["ref"].as_str().unwrap_or("");
            if base_ref != group.branch {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "PR target branch mismatch" }))));
            }
            payload["pull_request"]["merge_commit_sha"].as_str().unwrap_or("").to_string()
        }
        _ => {
            // Unknown strategy — fall back to push behaviour.
            let pushed_branch = payload["ref"].as_str()
                .and_then(|r| r.strip_prefix("refs/heads/"))
                .unwrap_or("");
            if pushed_branch != group.branch {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "branch not tracked" }))));
            }
            payload["after"].as_str().unwrap_or("").to_string()
        }
    };

    tokio::spawn(async move {
        if let Err(e) = crate::edge_functions::manager::deploy_from_git(&state, &group, &commit_sha, None).await {
            tracing::error!(group_id = %group.id, "edge fn deploy failed: {e}");
        }
    });

    Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "deploy triggered" }))))
}

/// POST /webhooks/gitlab/fn/:group_id/:token
async fn gitlab_fn_webhook(
    Path((group_id, token)): Path<(Uuid, String)>,
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ApiResponse<serde_json::Value>>, ApiAppError> {
    let group = load_fn_group(&state, group_id, &token).await?;

    // GitLab sends the secret as X-Gitlab-Token header
    let provided = headers.get("x-gitlab-token").and_then(|v| v.to_str().ok()).unwrap_or("");
    if provided != group.webhook_secret {
        return Err(ApiAppError(AppError::Unauthorized("token mismatch".into())));
    }

    if !group.auto_deploy {
        return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "auto-deploy disabled" }))));
    }

    let payload: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| ApiAppError(AppError::BadRequest(format!("invalid JSON: {e}"))))?;

    let object_kind = payload["object_kind"].as_str().unwrap_or("");

    let commit_sha = match group.deploy_strategy.as_str() {
        "push" => {
            if object_kind != "push" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored event (expected push)" }))));
            }
            let pushed_ref = payload["ref"].as_str().unwrap_or("");
            if pushed_ref.starts_with("refs/tags/") {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored tag push" }))));
            }
            let pushed_branch = pushed_ref.strip_prefix("refs/heads/").unwrap_or(pushed_ref);
            if pushed_branch != group.branch {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "branch not tracked" }))));
            }
            payload["checkout_sha"].as_str().unwrap_or("").to_string()
        }
        "tag" => {
            if object_kind != "tag_push" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored event (expected tag_push)" }))));
            }
            let tag = payload["ref"].as_str()
                .and_then(|r| r.strip_prefix("refs/tags/"))
                .unwrap_or("");
            if let Some(pattern) = &group.deploy_tag_pattern {
                if !matches_pattern(pattern, tag) {
                    return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "tag pattern mismatch" }))));
                }
            }
            payload["checkout_sha"].as_str().unwrap_or("").to_string()
        }
        "pull_request" => {
            // GitLab calls these merge requests; object_kind = "merge_request"
            if object_kind != "merge_request" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored event (expected merge_request)" }))));
            }
            let action = payload["object_attributes"]["action"].as_str().unwrap_or("");
            let state_val = payload["object_attributes"]["state"].as_str().unwrap_or("");
            if action != "merge" && state_val != "merged" {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "ignored (must be merged)" }))));
            }
            let target_branch = payload["object_attributes"]["target_branch"].as_str().unwrap_or("");
            if target_branch != group.branch {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "MR target branch mismatch" }))));
            }
            payload["object_attributes"]["merge_commit_sha"].as_str().unwrap_or("").to_string()
        }
        _ => {
            let pushed_branch = payload["ref"].as_str()
                .and_then(|r| r.strip_prefix("refs/heads/"))
                .unwrap_or("");
            if pushed_branch != group.branch {
                return Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "branch not tracked" }))));
            }
            payload["checkout_sha"].as_str().unwrap_or("").to_string()
        }
    };

    tokio::spawn(async move {
        if let Err(e) = crate::edge_functions::manager::deploy_from_git(&state, &group, &commit_sha, None).await {
            tracing::error!(group_id = %group.id, "edge fn deploy failed: {e}");
        }
    });

    Ok(Json(ApiResponse::ok(serde_json::json!({ "message": "deploy triggered" }))))
}

async fn load_fn_group(
    state: &AppState,
    group_id: Uuid,
    token: &str,
) -> Result<crate::edge_functions::models::EdgeFunctionGroup, ApiAppError> {
    let group: Option<crate::edge_functions::models::EdgeFunctionGroup> = sqlx::query_as(
        "SELECT id, org_id, project_id, provider, repo_url, branch, webhook_secret,
                last_deployed_sha, service_id,
                auto_deploy, deploy_strategy, deploy_tag_pattern,
                created_at
         FROM edge_function_groups WHERE id = $1"
    )
    .bind(group_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?;

    let group = group.ok_or_else(|| ApiAppError(AppError::NotFound("group not found".into())))?;

    if token != group.webhook_secret {
        return Err(ApiAppError(AppError::Unauthorized("invalid token".into())));
    }

    Ok(group)
}

impl From<(StatusCode, Json<ApiResponse<serde_json::Value>>)> for ApiAppError {
    fn from(_: (StatusCode, Json<ApiResponse<serde_json::Value>>)) -> Self {
        ApiAppError(AppError::Internal("unexpected conversion".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_update_image_tag_simple() {
        assert_eq!(
            update_image_tag("nginx:alpine", None, Some("1.25")),
            Some("nginx:1.25".to_string())
        );
    }

    #[test]
    fn test_update_image_tag_repository() {
        assert_eq!(
            update_image_tag("myorg/myapp:latest", None, Some("v1.2.3")),
            Some("myorg/myapp:v1.2.3".to_string())
        );
    }

    #[test]
    fn test_update_image_tag_without_existing_tag() {
        assert_eq!(
            update_image_tag("myorg/myapp", None, Some("v1.2.3")),
            Some("myorg/myapp:v1.2.3".to_string())
        );
    }

    #[test]
    fn test_update_image_tag_with_registry_port() {
        assert_eq!(
            update_image_tag("registry.example.com:5000/org/app:old", None, Some("new")),
            Some("registry.example.com:5000/org/app:new".to_string())
        );

        assert_eq!(
            update_image_tag("localhost:8080/app:v1", None, Some("v2")),
            Some("localhost:8080/app:v2".to_string())
        );
    }

    #[test]
    fn test_update_image_tag_explicit_image_override() {
        assert_eq!(
            update_image_tag("myorg/app:old", Some("ghcr.io/other/custom:v9"), Some("ignored")),
            Some("ghcr.io/other/custom:v9".to_string())
        );
    }

    #[test]
    fn test_update_image_tag_empty_or_none() {
        assert_eq!(update_image_tag("", None, Some("v1")), None);
        assert_eq!(update_image_tag("nginx:latest", None, None), None);
        assert_eq!(update_image_tag("nginx:latest", None, Some("   ")), None);
    }

    #[test]
    fn test_update_image_tag_strips_digest_pin() {
        assert_eq!(
            update_image_tag(
                "registry.nomi.build/nomi/nomi-dock-production/backend@sha256:3d5f1ed2955c",
                None,
                Some("v0.1.45.patch5")
            ),
            Some("registry.nomi.build/nomi/nomi-dock-production/backend:v0.1.45.patch5".to_string())
        );
        assert_eq!(
            update_image_tag(
                "registry.example.com:5000/org/app:latest@sha256:abcdef",
                None,
                Some("v2.0.0")
            ),
            Some("registry.example.com:5000/org/app:v2.0.0".to_string())
        );
    }

    #[test]
    fn test_deploy_webhook_payload_deserialization() {
        // Tag payload
        let payload: DeployWebhookPayload = serde_json::from_str(r#"{"tag": "v1.2.3"}"#).unwrap();
        assert_eq!(payload.tag.as_deref(), Some("v1.2.3"));
        assert_eq!(payload.image, None);

        // Image payload
        let payload: DeployWebhookPayload = serde_json::from_str(r#"{"image": "myorg/app:v1.2.3"}"#).unwrap();
        assert_eq!(payload.image.as_deref(), Some("myorg/app:v1.2.3"));

        // Docker Hub push_data payload
        let payload: DeployWebhookPayload = serde_json::from_str(r#"{"push_data": {"tag": "2.1.0"}}"#).unwrap();
        assert_eq!(
            payload.push_data.and_then(|pd| pd.tag).as_deref(),
            Some("2.1.0")
        );

        // Empty payload
        let payload: DeployWebhookPayload = serde_json::from_str("{}").unwrap();
        assert_eq!(payload.tag, None);
        assert_eq!(payload.image, None);
        assert!(payload.push_data.is_none());
    }

    #[test]
    fn test_normalize_webhook_tag_strips_refs_tags_and_whitespace() {
        assert_eq!(normalize_webhook_tag(Some("  refs/tags/v1.2.3  ")), Some("v1.2.3".to_string()));
        assert_eq!(normalize_webhook_tag(Some("v2.0.0")), Some("v2.0.0".to_string()));
        assert_eq!(normalize_webhook_tag(Some("refs/tags/")), None);
        assert_eq!(normalize_webhook_tag(Some("   ")), None);
        assert_eq!(normalize_webhook_tag(None), None);
    }

    #[test]
    fn test_parse_deploy_webhook_body_json_and_form_encoded() {
        let json_version = parse_deploy_webhook_body(br#"{"version":"v0.9.1"}"#);
        assert_eq!(json_version.version.as_deref(), Some("v0.9.1"));

        let json_image_tag = parse_deploy_webhook_body(br#"{"image_tag":"sha-abc123"}"#);
        assert_eq!(json_image_tag.image_tag.as_deref(), Some("sha-abc123"));

        let form = parse_deploy_webhook_body(b"tag=v1.4.2&image=ghcr.io%2Forg%2Fapp%3Av1.4.2");
        assert_eq!(form.tag.as_deref(), Some("v1.4.2"));
        assert_eq!(form.image.as_deref(), Some("ghcr.io/org/app:v1.4.2"));
    }
}
