//! Pure selection logic for the Docker image prune.
//!
//! Dormant apps have their Swarm services scaled to zero, so their images are
//! "unused" from Docker's point of view. The prune must still keep every image
//! that a service row points to.

use std::collections::HashSet;

use crate::types::ImageSummary;

/// Normalise a ref: strip a leading `docker.io/library/` or `docker.io/`, and
/// treat a bare name (no tag, no digest) as `name:latest`.
fn normalize_ref(r: &str) -> String {
    let r = r
        .strip_prefix("docker.io/library/")
        .or_else(|| r.strip_prefix("docker.io/"))
        .unwrap_or(r);
    if r.contains('@') || r.starts_with("sha256:") {
        return r.to_string();
    }
    let last = r.rsplit('/').next().unwrap_or(r);
    if last.contains(':') {
        r.to_string()
    } else {
        format!("{r}:latest")
    }
}

/// Returns the ids of images that should be deleted.
///
/// An image is kept when its id is in `in_use_ids`, when any of its tags matches
/// a (normalised) `keep_refs` / in-use ref, or when a `repo@sha256:...` ref in
/// either set points at its id.
pub fn images_to_remove(
    images: &[ImageSummary],
    in_use_ids: &HashSet<String>,
    keep_refs: &HashSet<String>,
) -> Vec<String> {
    let keep_tags: HashSet<String> = keep_refs
        .iter()
        .chain(in_use_ids.iter())
        .map(|r| normalize_ref(r))
        .collect();
    let keep_digests: Vec<&str> = keep_refs
        .iter()
        .chain(in_use_ids.iter())
        .filter_map(|r| r.split_once("@sha256:").map(|(_, d)| d))
        .collect();

    images
        .iter()
        .filter(|img| {
            if in_use_ids.contains(&img.id) {
                return false;
            }
            if img.tags.iter().any(|t| keep_tags.contains(&normalize_ref(t))) {
                return false;
            }
            let hex = img.id.strip_prefix("sha256:").unwrap_or(&img.id);
            if keep_digests.iter().any(|d| !d.is_empty() && hex.ends_with(d)) {
                return false;
            }
            true
        })
        .map(|img| img.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(id: &str, tags: &[&str]) -> ImageSummary {
        ImageSummary {
            id: id.to_string(),
            tags: tags.iter().map(|s| s.to_string()).collect(),
            size: 0,
            created: 0,
        }
    }

    fn set(v: &[&str]) -> HashSet<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn keeps_image_used_by_container() {
        let imgs = [img("sha256:aaa", &["x/y:1"])];
        assert!(images_to_remove(&imgs, &set(&["sha256:aaa"]), &set(&[])).is_empty());
    }

    #[test]
    fn keeps_image_matching_keep_tag() {
        let imgs = [img("sha256:aaa", &["registry.local/ns/app:abc"])];
        let keep = set(&["registry.local/ns/app:abc"]);
        assert!(images_to_remove(&imgs, &set(&[]), &keep).is_empty());
    }

    #[test]
    fn keep_matches_digest_reference() {
        let imgs = [img("sha256:deadbeef", &[])];
        let keep = set(&["registry.local/ns/app@sha256:deadbeef"]);
        assert!(images_to_remove(&imgs, &set(&[]), &keep).is_empty());
    }

    #[test]
    fn keep_matches_without_docker_io_prefix() {
        let imgs = [img("sha256:aaa", &["docker.io/library/nginx:1.27"])];
        let keep = set(&["nginx:1.27"]);
        assert!(images_to_remove(&imgs, &set(&[]), &keep).is_empty());
    }

    #[test]
    fn removes_unreferenced_tagged_image() {
        let imgs = [img("sha256:aaa", &["x/y:1"]), img("sha256:bbb", &["x/z:1"])];
        let out = images_to_remove(&imgs, &set(&[]), &set(&["x/z:1"]));
        assert_eq!(out, vec!["sha256:aaa".to_string()]);
    }

    #[test]
    fn removes_dangling_image() {
        let imgs = [img("sha256:aaa", &[])];
        let out = images_to_remove(&imgs, &set(&[]), &set(&["x/y:1"]));
        assert_eq!(out, vec!["sha256:aaa".to_string()]);
    }

    #[test]
    fn in_use_digest_ref_keeps_image() {
        let imgs = [img("sha256:deadbeef", &[])];
        let in_use = set(&["registry.local/ns/app@sha256:deadbeef"]);
        assert!(images_to_remove(&imgs, &in_use, &set(&[])).is_empty());
    }

    #[test]
    fn bare_name_matches_latest_tag() {
        let imgs = [img("sha256:aaa", &["nginx:latest"])];
        assert!(images_to_remove(&imgs, &set(&[]), &set(&["nginx"])).is_empty());
        let imgs = [img("sha256:aaa", &["docker.io/library/nginx:latest"])];
        assert!(images_to_remove(&imgs, &set(&["nginx"]), &set(&[])).is_empty());
    }
}
