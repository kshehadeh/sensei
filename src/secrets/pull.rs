//! Retrieves an item's content to memory or to a new local path.

use super::{
    archive,
    provider::{Detail, Field, Kind, Provider},
    restore::{Stage, private_temp},
    safe_file_name, tags, type_label,
};
use crate::process::{Cancelled, Control};
use anyhow::{Context, Result, bail, ensure};
use std::{fs, path::Path};
use zeroize::Zeroizing;

/// What pulling an item produces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Text,
    /// One field, which the user must choose.
    Field,
    /// A file, with its default name.
    File(String),
    /// A folder tree, with its default name.
    Folder(String),
}

pub fn content(detail: &Detail, as_zip: bool) -> Result<Content> {
    let kind = type_label(&detail.item);
    ensure!(
        !as_zip || (detail.item.kind == Kind::Document && kind == tags::TYPE_FOLDER),
        "--as-zip applies only to folders; {:?} is a {kind}",
        detail.item.title
    );
    Ok(match detail.item.kind {
        Kind::Note => Content::Text,
        Kind::Fields => Content::Field,
        Kind::Document if kind == tags::TYPE_TEXT => Content::Text,
        Kind::Document if kind == tags::TYPE_FOLDER && !as_zip => {
            let name = file_name(detail);
            let name = name.strip_suffix(".zip").unwrap_or(&name);
            Content::Folder(safe_file_name(if name.is_empty() {
                &detail.item.title
            } else {
                name
            }))
        }
        Kind::Document => Content::File(file_name(detail)),
    })
}

/// The stored file name, reduced to a single safe path segment.
fn file_name(detail: &Detail) -> String {
    let stored = detail.file_name.as_deref().unwrap_or_default();
    let base = stored.rsplit(['/', '\\']).next().unwrap_or_default();
    if matches!(base.trim(), "" | "." | "..") {
        safe_file_name(&detail.item.title)
    } else {
        safe_file_name(base)
    }
}

/// A field's name with its section, such as `Server.host`.
pub fn field_name(field: &Field) -> String {
    if field.section.is_empty() {
        field.label.clone()
    } else {
        format!("{}.{}", field.section, field.label)
    }
}

pub fn field_names(detail: &Detail) -> Vec<String> {
    detail.fields.iter().map(field_name).collect()
}

/// Find a field by ID, label, or section and label.
pub fn find_field<'a>(detail: &'a Detail, wanted: &str) -> Result<&'a Field> {
    if let Some(field) = detail.fields.iter().find(|field| field.id == wanted) {
        return Ok(field);
    }
    let wanted_lower = wanted.to_lowercase();
    let matches: Vec<&Field> = detail
        .fields
        .iter()
        .filter(|field| {
            field.label.to_lowercase() == wanted_lower
                || field_name(field).to_lowercase() == wanted_lower
        })
        .collect();
    match matches[..] {
        [field] => Ok(field),
        [] => bail!(
            "{:?} has no field {wanted:?} (available: {})",
            detail.item.title,
            field_names(detail).join(", ")
        ),
        _ => bail!(
            "Several fields on {:?} match {wanted:?}; use Section.label or a field ID",
            detail.item.title
        ),
    }
}

/// Read text content exactly as stored. `field` is required for items with
/// fields.
pub fn read(
    vault: &dyn Provider,
    detail: &Detail,
    field: Option<&Field>,
) -> Result<Zeroizing<Vec<u8>>> {
    let id = &detail.item.id;
    let text = match (detail.item.kind, field) {
        (Kind::Note, _) => vault.read_note(id)?,
        (Kind::Fields, Some(field)) => vault.read_field(id, &field.id)?,
        (Kind::Fields, None) => bail!("Choose a field to read from {:?}", detail.item.title),
        (Kind::Document, _) => {
            let folder = private_temp(".sensei-pull-", &std::env::temp_dir())?;
            let path = folder.path().join("payload");
            vault.download_document(id, &path)?;
            return Ok(Zeroizing::new(
                fs::read(&path).context("Cannot read the downloaded content")?,
            ));
        }
    };
    Ok(Zeroizing::new(text.as_bytes().to_vec()))
}

/// Save text to a new file that only the current user can read.
pub fn save_text(data: &[u8], destination: &Path) -> Result<()> {
    let stage = Stage::new(destination)?;
    let staged = stage.path("payload");
    // The staging folder is private, and a moved file keeps its own mode.
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&staged)?;
    std::io::Write::write_all(&mut file, data)
        .with_context(|| format!("Cannot save to {}", destination.display()))?;
    stage.publish_file(&staged)
}

/// Download a document to `destination`, which must not exist. Folders are
/// extracted. Nothing appears at the destination until it is complete.
pub fn save(
    vault: &dyn Provider,
    detail: &Detail,
    content: &Content,
    destination: &Path,
    control: &Control,
) -> Result<()> {
    let stage = Stage::new(destination)?;
    let staged = stage.path("payload");
    vault.download_document(&detail.item.id, &staged)?;
    #[cfg(unix)]
    {
        // Do not depend on the provider's tool for this.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600))
            .context("Cannot protect the downloaded content")?;
    }
    let check = || match control.is_cancelled() {
        true => Err(Cancelled),
        false => Ok(()),
    };
    if matches!(content, Content::Folder(_)) {
        let tree = stage.path("tree");
        archive::extract(&staged, &tree, archive::LIMITS, control)
            .with_context(|| format!("Cannot restore {:?}", detail.item.title))?;
        check()?;
        stage.publish_folder(&tree)
    } else {
        check()?;
        stage.publish_file(&staged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::provider::Item;

    fn detail(kind: Kind, tags: &[&str], file_name: Option<&str>) -> Detail {
        Detail {
            item: Item {
                id: "1".into(),
                title: "My/Item".into(),
                category: "Login".into(),
                kind,
                tags: tags.iter().map(|tag| tag.to_string()).collect(),
                created: None,
                updated: None,
            },
            description: String::new(),
            file_name: file_name.map(String::from),
            fields: [("u", "name", ""), ("a", "host", "A"), ("b", "Host", "B")]
                .map(|(id, label, section)| Field {
                    id: id.into(),
                    label: label.into(),
                    section: section.into(),
                })
                .into(),
        }
    }

    #[test]
    fn content_depends_on_category_and_type() {
        let folder = &["store/meta/type/folder"][..];
        let text = &["store/meta/type/text"][..];
        let document = |tags, name| content(&detail(Kind::Document, tags, name), false).unwrap();
        assert_eq!(document(folder, Some("a.zip")), Content::Folder("a".into()));
        assert_eq!(
            document(folder, Some(".zip")),
            Content::Folder("My_Item".into())
        );
        assert_eq!(document(&[], Some("a.zip")), Content::File("a.zip".into()));
        assert_eq!(document(text, Some("a.txt")), Content::Text);
        let zip = content(&detail(Kind::Document, folder, Some("a.zip")), true).unwrap();
        assert_eq!(zip, Content::File("a.zip".into()));
        assert!(content(&detail(Kind::Document, &[], None), true).is_err());
        // Stored names never choose where a file goes.
        for (stored, safe) in [
            (Some("../../etc/passwd"), "passwd"),
            (Some("C:\\x\\y.txt"), "y.txt"),
            (Some(".."), "My_Item"),
            (None, "My_Item"),
        ] {
            assert_eq!(document(&[], stored), Content::File(safe.into()));
        }
    }

    #[test]
    fn fields_are_found_only_when_unambiguous() {
        let login = detail(Kind::Fields, &[], None);
        for (wanted, id) in [("NAME", "u"), ("b.host", "b"), ("a", "a")] {
            assert_eq!(find_field(&login, wanted).unwrap().id, id);
        }
        let ambiguous = find_field(&login, "host").unwrap_err().to_string();
        assert!(ambiguous.contains("Several"), "{ambiguous}");
        let missing = find_field(&login, "pin").unwrap_err().to_string();
        assert!(missing.contains("name, A.host, B.Host"), "{missing}");
    }
}
