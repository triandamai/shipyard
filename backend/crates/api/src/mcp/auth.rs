//! Unified authentication & tenant-isolation extractor for MCP callers.

use axum::{async_trait, extract::FromRequestParts, http::request::Parts};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use shipyard_common::error::AppError;
use shipyard_mcp::McpError;

use crate::error::ApiAppError;
use crate::AppState;

#[derive(Debug, Clone)]
pub enum McpIdentity {
    Integration {
        integration_id: Uuid,
        key_id: Uuid,
        key_name: String,
        scopes: Vec<String>,
    },
    OrgKey {
        org_id: Uuid,
        key_id: Uuid,
        key_name: String,
        scopes: Vec<String>,
    },
    User {
        user_id: Uuid,
        email: String,
        is_superadmin: bool,
    },
}

#[derive(Debug, Clone)]
pub struct McpCaller {
    pub identity: McpIdentity,
    pub raw_token: String,
}

impl McpCaller {
    pub fn kind_label(&self) -> &'static str {
        match &self.identity {
            McpIdentity::Integration { .. } => "integration_key",
            McpIdentity::OrgKey { .. } => "org_api_key",
            McpIdentity::User {
                is_superadmin: true,
                ..
            } => "superadmin_user",
            McpIdentity::User { .. } => "user",
        }
    }

    pub fn is_integration(&self) -> bool {
        matches!(self.identity, McpIdentity::Integration { .. })
    }

    pub fn is_superadmin(&self) -> bool {
        matches!(
            self.identity,
            McpIdentity::User {
                is_superadmin: true,
                ..
            }
        )
    }

    pub fn can_read(&self) -> bool {
        match &self.identity {
            McpIdentity::Integration { .. } => true,
            McpIdentity::OrgKey { scopes, .. } => scopes
                .iter()
                .any(|s| matches!(s.as_str(), "read" | "deploy" | "write" | "admin")),
            McpIdentity::User { .. } => true,
        }
    }

    pub fn can_deploy(&self) -> bool {
        match &self.identity {
            McpIdentity::Integration { scopes, .. } => scopes.iter().any(|s| s == "manage"),
            McpIdentity::OrgKey { scopes, .. } => scopes
                .iter()
                .any(|s| matches!(s.as_str(), "deploy" | "write" | "admin")),
            McpIdentity::User { .. } => true,
        }
    }

    pub fn can_manage(&self) -> bool {
        match &self.identity {
            McpIdentity::Integration { scopes, .. } => scopes.iter().any(|s| s == "manage"),
            McpIdentity::OrgKey { scopes, .. } => {
                scopes.iter().any(|s| matches!(s.as_str(), "write" | "admin"))
            }
            McpIdentity::User { .. } => true,
        }
    }

    pub fn scopes_list(&self) -> Vec<String> {
        match &self.identity {
            McpIdentity::Integration { scopes, .. } | McpIdentity::OrgKey { scopes, .. } => {
                scopes.clone()
            }
            McpIdentity::User {
                is_superadmin: true,
                ..
            } => vec!["user".into(), "superadmin".into()],
            McpIdentity::User { .. } => vec!["user".into()],
        }
    }

    pub fn actor_type(&self) -> &'static str {
        match &self.identity {
            McpIdentity::Integration { .. } => "integration",
            McpIdentity::OrgKey { .. } => "api_key",
            McpIdentity::User { .. } => "user",
        }
    }

    pub fn actor_id(&self) -> Uuid {
        match &self.identity {
            McpIdentity::Integration { key_id, .. } | McpIdentity::OrgKey { key_id, .. } => {
                *key_id
            }
            McpIdentity::User { user_id, .. } => *user_id,
        }
    }

    pub fn actor_name(&self) -> &str {
        match &self.identity {
            McpIdentity::Integration { key_name, .. } | McpIdentity::OrgKey { key_name, .. } => {
                key_name
            }
            McpIdentity::User { email, .. } => email,
        }
    }

    pub fn user_id_opt(&self) -> Option<Uuid> {
        match &self.identity {
            McpIdentity::User { user_id, .. } => Some(*user_id),
            _ => None,
        }
    }

    /// Returns `Ok(None)` for superadmin users (unrestricted), or `Ok(Some(org_ids))`
    /// containing every organization this caller may access.
    pub async fn accessible_org_ids(&self, db: &PgPool) -> Result<Option<Vec<Uuid>>, McpError> {
        match &self.identity {
            McpIdentity::User {
                is_superadmin: true,
                ..
            } => Ok(None),
            McpIdentity::User { user_id, .. } => {
                let ids: Vec<Uuid> =
                    sqlx::query_scalar("SELECT org_id FROM org_members WHERE user_id = $1")
                        .bind(user_id)
                        .fetch_all(db)
                        .await
                        .map_err(|e| McpError::Internal(e.to_string()))?;
                Ok(Some(ids))
            }
            McpIdentity::OrgKey { org_id, .. } => Ok(Some(vec![*org_id])),
            McpIdentity::Integration { integration_id, .. } => {
                let ids: Vec<Uuid> =
                    sqlx::query_scalar("SELECT id FROM organizations WHERE integration_id = $1")
                        .bind(integration_id)
                        .fetch_all(db)
                        .await
                        .map_err(|e| McpError::Internal(e.to_string()))?;
                Ok(Some(ids))
            }
        }
    }

    /// Resolve an organization identifier (`UUID`, `slug`, or `external_id`) strictly
    /// within the caller's authorized organizations.
    pub async fn resolve_org_id(&self, db: &PgPool, identifier: &str) -> Result<Uuid, McpError> {
        let trimmed = identifier.trim();
        if trimmed.is_empty() {
            return Err(McpError::InvalidParams("org identifier cannot be empty".into()));
        }
        let as_uuid = Uuid::parse_str(trimmed).ok();
        let row: Option<Uuid> = match &self.identity {
            McpIdentity::Integration { integration_id, .. } => sqlx::query_scalar(
                "SELECT id FROM organizations
                 WHERE integration_id = $1 AND (external_id = $2 OR id = $3 OR slug = $2)
                 ORDER BY (external_id = $2) DESC LIMIT 1",
            )
            .bind(integration_id)
            .bind(trimmed)
            .bind(as_uuid)
            .fetch_optional(db)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?,
            McpIdentity::OrgKey { org_id, .. } => sqlx::query_scalar(
                "SELECT id FROM organizations
                 WHERE id = $1 AND (external_id = $2 OR id = $3 OR slug = $2)",
            )
            .bind(org_id)
            .bind(trimmed)
            .bind(as_uuid)
            .fetch_optional(db)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?,
            McpIdentity::User {
                is_superadmin: true,
                ..
            } => sqlx::query_scalar(
                "SELECT id FROM organizations
                 WHERE external_id = $1 OR id = $2 OR slug = $1
                 ORDER BY (external_id = $1) DESC LIMIT 1",
            )
            .bind(trimmed)
            .bind(as_uuid)
            .fetch_optional(db)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?,
            McpIdentity::User { user_id, .. } => sqlx::query_scalar(
                "SELECT o.id FROM organizations o
                 JOIN org_members m ON m.org_id = o.id
                 WHERE m.user_id = $1
                   AND (o.external_id = $2 OR o.id = $3 OR o.slug = $2)
                 ORDER BY (o.external_id = $2) DESC LIMIT 1",
            )
            .bind(user_id)
            .bind(trimmed)
            .bind(as_uuid)
            .fetch_optional(db)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?,
        };

        row.ok_or_else(|| McpError::NotFound(format!("Organization '{trimmed}' not found")))
    }

    pub async fn require_org_read(&self, db: &PgPool, org_id: Uuid) -> Result<(), McpError> {
        if !self.can_read() {
            return Err(McpError::Forbidden(
                "Caller credential does not allow read access".into(),
            ));
        }
        match self.accessible_org_ids(db).await? {
            None => Ok(()),
            Some(ids) if ids.contains(&org_id) => Ok(()),
            Some(_) => Err(McpError::NotFound(format!("Organization '{org_id}' not found"))),
        }
    }

    pub async fn require_org_deploy(&self, db: &PgPool, org_id: Uuid) -> Result<(), McpError> {
        if !self.can_deploy() {
            return Err(McpError::Forbidden(
                "Caller credential lacks deploy/write/manage permission".into(),
            ));
        }
        self.require_org_read(db, org_id).await
    }

    /// Resolve a project ID and verify read access; returns `org_id`.
    pub async fn resolve_project(&self, db: &PgPool, project_id: Uuid) -> Result<Uuid, McpError> {
        let org_id: Option<Uuid> = sqlx::query_scalar("SELECT org_id FROM projects WHERE id = $1")
            .bind(project_id)
            .fetch_optional(db)
            .await
            .map_err(|e| McpError::Internal(e.to_string()))?;

        let org_id =
            org_id.ok_or_else(|| McpError::NotFound(format!("Project '{project_id}' not found")))?;
        self.require_org_read(db, org_id).await?;
        Ok(org_id)
    }

    /// Resolve a service ID and verify read access; returns `(org_id, project_id)`.
    pub async fn resolve_service(
        &self,
        db: &PgPool,
        service_id: Uuid,
    ) -> Result<(Uuid, Uuid), McpError> {
        let row: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT p.org_id, s.project_id
             FROM services s
             JOIN projects p ON p.id = s.project_id
             WHERE s.id = $1",
        )
        .bind(service_id)
        .fetch_optional(db)
        .await
        .map_err(|e| McpError::Internal(e.to_string()))?;

        let (org_id, project_id) =
            row.ok_or_else(|| McpError::NotFound(format!("Service '{service_id}' not found")))?;
        self.require_org_read(db, org_id).await?;
        Ok((org_id, project_id))
    }

    pub async fn audit(
        &self,
        db: &PgPool,
        action: &str,
        resource_type: &str,
        resource_id: Option<Uuid>,
        mut metadata: serde_json::Value,
    ) {
        if let Some(obj) = metadata.as_object_mut() {
            obj.insert("via".into(), serde_json::json!("mcp"));
        }
        let _ = sqlx::query(
            r#"INSERT INTO audit_logs
                   (id, user_id, actor_type, actor_id, actor_name,
                    action, resource_type, resource_id, ip_address, metadata, created_at)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, $9, NOW())"#,
        )
        .bind(Uuid::now_v7())
        .bind(self.user_id_opt())
        .bind(self.actor_type())
        .bind(self.actor_id())
        .bind(self.actor_name())
        .bind(action)
        .bind(resource_type)
        .bind(resource_id)
        .bind(metadata)
        .execute(db)
        .await;
    }
}

fn extract_raw_token(headers: &axum::http::HeaderMap, query: Option<&str>) -> Option<String> {
    if let Some(auth) = headers.get(axum::http::header::AUTHORIZATION) {
        if let Ok(s) = auth.to_str() {
            let trimmed = s.trim();
            if let Some(tok) = trimmed
                .strip_prefix("Bearer ")
                .or_else(|| trimmed.strip_prefix("bearer "))
            {
                let t = tok.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
        }
    }
    if let Some(k) = headers.get("x-api-key") {
        if let Ok(s) = k.to_str() {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "api_key" || k == "token" {
                    let decoded = urlencoding::decode(v)
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| v.to_string());
                    let t = decoded.trim();
                    if !t.is_empty() {
                        return Some(t.to_string());
                    }
                }
            }
        }
    }
    None
}

fn hash_key(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.as_bytes()))
}

#[async_trait]
impl FromRequestParts<AppState> for McpCaller {
    type Rejection = ApiAppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let raw_token = extract_raw_token(&parts.headers, parts.uri.query()).ok_or_else(|| {
            ApiAppError(AppError::Unauthorized(
                "Missing MCP credentials. Send 'Authorization: Bearer <token>', 'X-API-Key: <token>', or '?api_key=<token>' (accepts ship_int_..., ship_..., or a Shipyard access JWT).".into(),
            ))
        })?;

        // 1. Platform integration key (`ship_int_...`, e.g., Nomi)
        if raw_token.starts_with(crate::integration::KEY_PREFIX) {
            let row = sqlx::query_as::<_, (Uuid, Uuid, String, Vec<String>)>(
                "SELECT k.id, k.integration_id, k.name, k.scopes
                 FROM integration_keys k
                 WHERE k.key_hash = $1 AND k.revoked_at IS NULL",
            )
            .bind(hash_key(&raw_token))
            .fetch_optional(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
            .ok_or_else(|| {
                ApiAppError(AppError::Unauthorized(
                    "Invalid or revoked integration key.".into(),
                ))
            })?;

            let (key_id, integration_id, key_name, scopes) = row;
            let db = state.db.clone();
            tokio::spawn(async move {
                let _ = sqlx::query("UPDATE integration_keys SET last_used_at = NOW() WHERE id = $1")
                    .bind(key_id)
                    .execute(&db)
                    .await;
            });

            return Ok(McpCaller {
                identity: McpIdentity::Integration {
                    integration_id,
                    key_id,
                    key_name,
                    scopes,
                },
                raw_token,
            });
        }

        // 2. Organization API key (`ship_...`)
        if raw_token.starts_with("ship_") {
            let row = sqlx::query_as::<_, (Uuid, Uuid, String, Vec<String>)>(
                "SELECT k.id, k.org_id, k.name, k.scopes
                 FROM api_keys k
                 WHERE k.key_hash = $1 AND (k.expires_at IS NULL OR k.expires_at > NOW())",
            )
            .bind(hash_key(&raw_token))
            .fetch_optional(&state.db)
            .await
            .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
            .ok_or_else(|| {
                ApiAppError(AppError::Unauthorized("Invalid or expired API key.".into()))
            })?;

            let (key_id, org_id, key_name, scopes) = row;
            let db = state.db.clone();
            tokio::spawn(async move {
                let _ = sqlx::query("UPDATE api_keys SET last_used_at = NOW() WHERE id = $1")
                    .bind(key_id)
                    .execute(&db)
                    .await;
            });

            return Ok(McpCaller {
                identity: McpIdentity::OrgKey {
                    org_id,
                    key_id,
                    key_name,
                    scopes,
                },
                raw_token,
            });
        }

        // 3. Dashboard user access JWT
        let claims = crate::auth::decode_token(&raw_token, &state.config.auth.jwt_secret)
            .map_err(ApiAppError)?;
        if claims.token_type != "access" {
            return Err(ApiAppError(AppError::Unauthorized(
                "Token is not an access token".into(),
            )));
        }
        let user_id = Uuid::parse_str(&claims.sub)
            .map_err(|_| ApiAppError(AppError::Unauthorized("Invalid user ID in token".into())))?;

        let is_superadmin: bool =
            sqlx::query_scalar("SELECT COALESCE(is_superadmin, false) FROM users WHERE id = $1")
                .bind(user_id)
                .fetch_optional(&state.db)
                .await
                .map_err(|e| ApiAppError(AppError::Database(e.to_string())))?
                .unwrap_or(false);

        Ok(McpCaller {
            identity: McpIdentity::User {
                user_id,
                email: claims.email,
                is_superadmin,
            },
            raw_token,
        })
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderMap;

    use super::extract_raw_token;

    #[test]
    fn extract_raw_token_supports_headers_and_query_params() {
        let mut h = HeaderMap::new();
        h.insert("authorization", "Bearer ship_abc123".parse().unwrap());
        assert_eq!(
            extract_raw_token(&h, Some("api_key=ignored")).as_deref(),
            Some("ship_abc123")
        );

        let mut x = HeaderMap::new();
        x.insert("x-api-key", "ship_int_xyz".parse().unwrap());
        assert_eq!(extract_raw_token(&x, None).as_deref(), Some("ship_int_xyz"));

        let empty = HeaderMap::new();
        assert_eq!(
            extract_raw_token(&empty, Some("pattern=deployment.*&api_key=ship_q1")).as_deref(),
            Some("ship_q1")
        );
        assert_eq!(
            extract_raw_token(&empty, Some("token=ship_q2%2Bextra")).as_deref(),
            Some("ship_q2+extra")
        );
        assert_eq!(extract_raw_token(&empty, Some("pattern=*")), None);
    }
}
