//! The `store/` tag namespace that marks and describes stored items.
//!
//! Any vault item with a tag under `store/` is discoverable, and tags under
//! `store/meta/` are maintained automatically. The names match the `store`
//! command line tool so both work on the same vault.

use anyhow::{Result, bail, ensure};

pub const ROOT: &str = "store";
pub const META_ROOT: &str = "store/meta";
/// Marks items whose content Sensei and `store` may replace.
pub const MANAGED: &str = "store/meta/managed/v1";
pub const TYPE_FILE: &str = "file";
pub const TYPE_FOLDER: &str = "folder";
pub const TYPE_TEXT: &str = "text";

/// Expand a short tag (`project/api`) to its full form (`store/project/api`).
pub fn normalize(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_matches('/');
    ensure!(!trimmed.is_empty(), "A tag cannot be empty");
    ensure!(!trimmed.contains(','), "Tag {raw:?} cannot contain a comma");
    let segments: Vec<&str> = trimmed.split('/').map(str::trim).collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        bail!("Tag {raw:?} contains an empty segment");
    }
    let tag = segments.join("/");
    Ok(if is_store(&tag) {
        tag
    } else {
        format!("{ROOT}/{tag}")
    })
}

/// Normalize every tag, dropping repeats.
pub fn normalize_all(raw: &[String]) -> Result<Vec<String>> {
    let mut tags = vec![];
    for tag in raw {
        let tag = normalize(tag)?;
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    Ok(tags)
}

/// Normalize labels chosen by the user, refusing the ones kept automatically.
pub fn normalize_labels(raw: &[String]) -> Result<Vec<String>> {
    let labels = normalize_all(raw)?;
    for label in &labels {
        ensure!(
            label != ROOT,
            "Tag {label:?} is too broad; use a label such as project/api"
        );
        ensure!(
            !is_meta(label),
            "Tag {label:?} is reserved; tags under {META_ROOT}/ are set automatically"
        );
    }
    Ok(labels)
}

/// Build `store/meta/<key>/<segments>`, or nothing if no segment has text.
pub fn build<'a>(key: &str, segments: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let segments: Vec<String> = segments
        .into_iter()
        .map(|segment| segment.trim().replace([',', '/'], "_"))
        .filter(|segment| !segment.is_empty())
        .collect();
    (!segments.is_empty()).then(|| format!("{META_ROOT}/{key}/{}", segments.join("/")))
}

/// Keep every existing tag except automatic metadata, then add `groups`.
pub fn merge(existing: &[String], groups: &[&[String]]) -> Vec<String> {
    let mut tags: Vec<String> = existing
        .iter()
        .filter(|tag| !is_meta(tag))
        .chain(groups.iter().copied().flatten())
        .cloned()
        .collect();
    tags.sort_unstable();
    tags.dedup();
    tags
}

/// Whether `tag` equals `parent` or is nested beneath it, by whole segment.
pub fn matches(tag: &str, parent: &str) -> bool {
    tag.strip_prefix(parent)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether every filter matches at least one tag.
pub fn matches_all(tags: &[String], filters: &[String]) -> bool {
    filters
        .iter()
        .all(|filter| tags.iter().any(|tag| matches(tag, filter)))
}

pub fn is_store(tag: &str) -> bool {
    matches(tag, ROOT)
}

pub fn is_meta(tag: &str) -> bool {
    matches(tag, META_ROOT)
}

pub fn discoverable(tags: &[String]) -> bool {
    tags.iter().any(|tag| is_store(tag))
}

/// Drop the `store/` prefix for display.
pub fn short(tag: &str) -> &str {
    tag.strip_prefix("store/").unwrap_or(tag)
}

/// The value of the first `store/meta/<key>/<value>` tag, which may itself
/// contain slashes.
pub fn meta_value<'a>(tags: &'a [String], key: &str) -> Option<&'a str> {
    tags.iter().find_map(|tag| {
        tag.strip_prefix(META_ROOT)?
            .strip_prefix('/')?
            .strip_prefix(key)?
            .strip_prefix('/')
    })
}

/// The content type recorded in the tags.
pub fn type_of(tags: &[String]) -> Option<&str> {
    meta_value(tags, "type").map(|value| value.split('/').next().unwrap_or(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn normalizes_short_and_full_tags() {
        for (raw, full) in [
            ("project/api", "store/project/api"),
            ("store/project/api", "store/project/api"),
            (" /project/ api/ ", "store/project/api"),
            ("meta/type/file", "store/meta/type/file"),
            ("store", "store"),
            ("storefront", "store/storefront"),
        ] {
            assert_eq!(normalize(raw).unwrap(), full);
        }
        for bad in ["", "/", "a,b", "a//b"] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
        assert_eq!(
            normalize_all(&tags(&["a", "store/a", "b"])).unwrap(),
            ["store/a", "store/b"]
        );
    }

    #[test]
    fn filters_match_whole_segments() {
        assert!(matches("store/project/api", "store/project"));
        assert!(!matches("store/projectile", "store/project"));
        assert!(!is_store("storefront") && !is_meta("store/metal"));
        let item = tags(&["store/project/api", "store/meta/type/file"]);
        assert!(matches_all(
            &item,
            &tags(&["store/project", "store/meta/type/file"])
        ));
        assert!(!matches_all(
            &item,
            &tags(&["store/project", "store/meta/type/folder"])
        ));
        assert!(matches_all(&item, &[]));
    }

    #[test]
    fn reads_metadata_values() {
        let item = tags(&[
            "store/project/api",
            "store/meta/host/laptop",
            "store/meta/source/Users/me/dev",
            "store/meta/type/folder/extra",
        ]);
        assert_eq!(meta_value(&item, "host"), Some("laptop"));
        assert_eq!(meta_value(&item, "source"), Some("Users/me/dev"));
        assert_eq!(meta_value(&item, "os"), None);
        assert_eq!(type_of(&item), Some("folder"));
        assert_eq!(short("store/project/api"), "project/api");
    }

    #[test]
    fn user_labels_cannot_imitate_metadata() {
        for bad in ["meta/type/file", "store/meta", "store"] {
            assert!(normalize_labels(&tags(&[bad])).is_err(), "{bad}");
        }
        assert!(normalize_labels(&tags(&["metal"])).is_ok());
    }

    #[test]
    fn merging_replaces_metadata_and_keeps_labels() {
        let existing = tags(&[
            "personal",
            "store/team/web",
            "store/meta/host/laptop",
            "store/meta/type/file",
        ]);
        let merged = merge(
            &existing,
            &[
                &tags(&["store/project/api", "personal"]),
                &tags(&["store/meta/host/desktop"]),
            ],
        );
        assert_eq!(
            merged,
            [
                "personal",
                "store/meta/host/desktop",
                "store/project/api",
                "store/team/web"
            ]
        );
    }

    #[test]
    fn builds_metadata_from_clean_segments() {
        assert_eq!(
            build("source", ["", "Users", "me", "a,b", ""]).unwrap(),
            "store/meta/source/Users/me/a_b"
        );
        assert_eq!(build("host", [" "]), None);
    }
}
