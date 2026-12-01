//! Dormancy helpers shared by the engine and the API.
//!
//! The API puts idle environments to sleep and wakes them; the engine clears
//! dormancy when it deploys into a sleeping environment. The engine crate can't
//! depend on the API crate, so the pieces both sides need live here.

use uuid::Uuid;

/// File name of a project's dormant Traefik file-provider config, inside
/// `traefik.dynamic_config_dir`. Derived from the id only, never a slug.
///
/// Uses the full id: project ids are UUIDv7, whose first 8 hex characters are
/// timestamp bits shared by projects created about a minute apart.
pub fn dormant_file_name(project_id: Uuid) -> String {
    format!("dormant-{project_id}.yml")
}

/// Deletes the project's dormant file from `dynamic_config_dir`, so Traefik
/// routes its domains to the app again. A file that is already gone is fine.
pub async fn remove_dormant_file(dynamic_config_dir: &str, project_id: Uuid) -> std::io::Result<()> {
    let path = std::path::Path::new(dynamic_config_dir).join(dormant_file_name(project_id));
    match tokio::fs::remove_file(&path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dormant_file_name_uses_the_full_id() {
        let id = Uuid::parse_str("0193a1b2-c3d4-7e5f-8071-8293a4b5c6d7").unwrap();
        assert_eq!(dormant_file_name(id), "dormant-0193a1b2-c3d4-7e5f-8071-8293a4b5c6d7.yml");
    }

    #[test]
    fn ids_sharing_a_prefix_get_different_files() {
        let a = Uuid::parse_str("0193a1b2-c3d4-7e5f-8071-8293a4b5c6d7").unwrap();
        let b = Uuid::parse_str("0193a1b2-ffff-7e5f-8071-000000000001").unwrap();
        assert_ne!(dormant_file_name(a), dormant_file_name(b));
    }

    #[tokio::test]
    async fn remove_dormant_file_deletes_and_tolerates_missing() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::now_v7();
        let path = dir.path().join(dormant_file_name(id));
        std::fs::write(&path, "http: {}\n").unwrap();
        let d = dir.path().to_str().unwrap();
        remove_dormant_file(d, id).await.unwrap();
        assert!(!path.exists());
        remove_dormant_file(d, id).await.unwrap();
    }
}
