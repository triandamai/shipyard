//! Names of the per-service Traefik (`.yml`) and nginx (`.conf`) route files.
//!
//! Files are named `{project slug}.{service slug}.{service id}.{ext}`. The slugs
//! are only there to be readable: service slugs are unique per project, project
//! slugs per org, and both can change when something is moved, so the service id
//! is what identifies the file. Naming files by slug alone let two projects with
//! a `backend` service overwrite each other's routes.
//!
//! The layout is flat on purpose: Traefik loads sub-directories of its dynamic
//! config dir but does not watch them, and nginx only includes `conf.d/*.conf`.

use std::path::Path;

use uuid::Uuid;

/// Keeps each slug part short enough for the 255-byte file name limit.
const MAX_SLUG_LEN: usize = 60;

fn clean(slug: &str) -> String {
    slug.chars()
        .take(MAX_SLUG_LEN)
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect()
}

/// File name, without extension, for a service's route file.
pub fn route_file_stem(project_slug: &str, service_slug: &str, service_id: Uuid) -> String {
    format!("{}.{}.{service_id}", clean(project_slug), clean(service_slug))
}

/// The service a route file belongs to, or `None` if it isn't named by
/// [`route_file_stem`].
pub fn route_file_owner(file_name: &str, ext: &str) -> Option<Uuid> {
    let stem = file_name.strip_suffix(ext)?.strip_suffix('.')?;
    let (prefix, id) = stem.rsplit_once('.')?;
    let parsed = Uuid::parse_str(id).ok()?;
    (prefix.contains('.') && parsed.to_string() == id).then_some(parsed)
}

/// The service's route file in `dir`, whatever slugs it was written under.
pub async fn find_route_file(dir: &Path, service_id: Uuid, ext: &str) -> Option<std::path::PathBuf> {
    let mut entries = tokio::fs::read_dir(dir).await.ok()?;
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry.file_name().to_str().and_then(|n| route_file_owner(n, ext)) == Some(service_id) {
            return Some(entry.path());
        }
    }
    None
}

/// Deletes the service's route files in `dir`, except the one named `keep`.
/// Matching on the id also catches files written under earlier slugs.
pub async fn remove_route_files(dir: &Path, service_id: Uuid, ext: &str, keep: Option<&str>) -> std::io::Result<usize> {
    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut removed = 0;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if Some(name) == keep || route_file_owner(name, ext) != Some(service_id) {
            continue;
        }
        match tokio::fs::remove_file(entry.path()).await {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_slugs_never_share_a_file() {
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        assert_ne!(route_file_stem("shop", "backend", a), route_file_stem("shop", "backend", b));
        assert_eq!(route_file_stem("shop", "backend", a), format!("shop.backend.{a}"));
    }

    #[test]
    fn unsafe_and_long_slugs_give_a_valid_name() {
        let id = Uuid::now_v7();
        assert_eq!(route_file_stem("../x", "a/b.c", id), format!("---x.a-b-c.{id}"));
        assert!(route_file_stem(&"p".repeat(300), &"s".repeat(300), id).len() < 200);
    }

    #[test]
    fn owner_is_read_only_from_our_own_names() {
        let id = Uuid::now_v7();
        assert_eq!(route_file_owner(&format!("shop.backend.{id}.yml"), "yml"), Some(id));
        for other in ["backend.yml", "shipyard.yml", "efg-0193a1b2.yml"] {
            assert_eq!(route_file_owner(other, "yml"), None);
        }
        assert_eq!(route_file_owner(&format!("dormant-{id}.yml"), "yml"), None);
        assert_eq!(route_file_owner(&format!("static-project-{id}.yml"), "yml"), None);
        assert_eq!(route_file_owner(&format!("shop.backend.{id}.conf"), "yml"), None);
    }

    #[tokio::test]
    async fn removes_only_the_services_own_files() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        let old = format!("{}.yml", route_file_stem("old", "backend", a));
        let current = format!("{}.yml", route_file_stem("new", "backend", a));
        let other = format!("{}.yml", route_file_stem("new", "backend", b));
        for f in [&old, &current, &other] {
            std::fs::write(dir.path().join(f), "x").unwrap();
        }
        assert_eq!(find_route_file(dir.path(), b, "yml").await, Some(dir.path().join(&other)));
        assert_eq!(remove_route_files(dir.path(), a, "yml", Some(&current)).await.unwrap(), 1);
        assert!(!dir.path().join(&old).exists() && dir.path().join(&current).exists());
        assert_eq!(remove_route_files(dir.path(), a, "yml", None).await.unwrap(), 1);
        assert!(dir.path().join(&other).exists());
        assert_eq!(remove_route_files(&dir.path().join("missing"), a, "yml", None).await.unwrap(), 0);
    }
}
