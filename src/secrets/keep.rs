//! Stores files, folders, and text in a vault.

use super::{
    archive,
    process::{Cancelled, Control, Input},
    provider::{Document, Item, Kind, Note, Provider},
    restore, safe_file_name, tags,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File},
    io::{self, Seek},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub enum Source {
    Path(PathBuf),
    Text(Zeroizing<String>),
}

pub struct Keep {
    pub name: String,
    pub source: Source,
    /// The user's labels, short or full.
    pub tags: Vec<String>,
    /// Changed only when given.
    pub description: Option<String>,
}

pub struct Kept {
    pub name: String,
    pub kind: &'static str,
    pub size: u64,
    pub created: bool,
    /// Why the item was saved only in part, such as without its description.
    pub incomplete: Option<String>,
}

/// File content ready to send.
struct Payload {
    content: Input,
    file_name: String,
    kind: &'static str,
    size: u64,
    folder: PathBuf,
}

/// Create an item, or replace the content of the item of that name if it was
/// created by this function or the `store` tool.
pub fn keep(vault: &dyn Provider, request: Keep, control: &Control) -> Result<Kept> {
    let name = request.name.trim();
    ensure!(!name.is_empty(), "An item name is required");
    ensure!(
        !name.chars().any(char::is_control),
        "An item name cannot contain line breaks or control characters"
    );
    let labels = tags::normalize_labels(&request.tags)?;
    let description = request.description.as_deref();
    let result = match request.source {
        Source::Path(path) => {
            let payload = prepare(&path, control)?;
            let existing = find_existing(vault, name, payload.kind)?;
            let meta = meta_tags(payload.kind, Some(&payload.folder));
            let (kind, size) = (payload.kind, payload.size);
            let tags = merged(existing.as_ref(), &labels, &meta);
            let document = Document {
                title: name,
                file_name: &payload.file_name,
                tags: &tags,
                description,
                content: payload.content,
            };
            save_document(vault, existing.as_ref(), document).map(|saved| (kind, size, saved))
        }
        Source::Text(text) => {
            ensure!(!text.is_empty(), "No text was provided");
            let existing = find_existing(vault, name, tags::TYPE_TEXT)?;
            let tags = merged(
                existing.as_ref(),
                &labels,
                &meta_tags(tags::TYPE_TEXT, None),
            );
            let size = text.len() as u64;
            let saved = if existing
                .as_ref()
                .is_some_and(|item| item.kind == Kind::Document)
            {
                // An item cannot change category, so a document stays one.
                let document = Document {
                    title: name,
                    file_name: &format!("{}.txt", safe_file_name(name)),
                    tags: &tags,
                    description,
                    content: Box::new(io::Cursor::new(Zeroizing::new(text.as_bytes().to_vec()))),
                };
                save_document(vault, existing.as_ref(), document)
            } else {
                let note = Note {
                    title: name,
                    tags: &tags,
                    description,
                    text: &text,
                };
                match &existing {
                    Some(item) => vault.update_note(&item.id, note).map(|()| None),
                    None => vault.create_note(note).map(|created| created.incomplete),
                }
                .map(|incomplete| (existing.is_none(), incomplete))
            };
            saved.map(|saved| (tags::TYPE_TEXT, size, saved))
        }
    };
    let (kind, size, (created, incomplete)) = result.map_err(|error| {
        if error.is::<Cancelled>() {
            error.context("Canceled while saving; check whether the item was already saved")
        } else {
            error
        }
    })?;
    Ok(Kept {
        name: name.into(),
        kind,
        size,
        created,
        incomplete,
    })
}

/// Returns whether an item was created, and why it is incomplete if it is.
fn save_document(
    vault: &dyn Provider,
    existing: Option<&Item>,
    document: Document,
) -> Result<(bool, Option<String>)> {
    Ok(match existing {
        Some(item) => {
            vault.update_document(&item.id, document)?;
            (false, None)
        }
        None => (true, vault.create_document(document)?.incomplete),
    })
}

/// The item that may be replaced, or an error if saving under this name would
/// touch something the user keeps for another purpose.
fn find_existing(vault: &dyn Provider, name: &str, kind: &str) -> Result<Option<Item>> {
    let mut matches = vault.list_items()?;
    matches.retain(|item| item.title == name);
    if matches.len() > 1 {
        let ids: Vec<&str> = matches.iter().map(|item| item.id.as_str()).collect();
        bail!(
            "{} items in the vault are named {name:?} ({}); rename or delete the duplicates first",
            ids.len(),
            ids.join(", ")
        );
    }
    let Some(item) = matches.pop() else {
        return Ok(None);
    };
    let managed = item.tags.iter().any(|tag| tag == tags::MANAGED);
    ensure!(
        managed && item.kind != Kind::Fields,
        "{name:?} already exists as a {} that Sensei did not create; choose a different name",
        item.category
    );
    ensure!(
        item.kind == Kind::Document || kind == tags::TYPE_TEXT,
        "{name:?} holds text; replace it with --text, or choose a different name"
    );
    Ok(Some(item))
}

fn merged(existing: Option<&Item>, labels: &[String], meta: &[String]) -> Vec<String> {
    tags::merge(
        existing.map_or(&[], |item| item.tags.as_slice()),
        &[labels, meta],
    )
}

fn meta_tags(kind: &str, folder: Option<&Path>) -> Vec<String> {
    // Match the platform names the `store` tool records.
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let mut tags = vec![tags::MANAGED.to_string()];
    tags.extend(tags::build("type", [kind]));
    tags.extend(tags::build("os", [os]));
    tags.extend(tags::build("host", [host_name().as_str()]));
    if let Some(folder) = folder {
        let folder = folder.to_string_lossy();
        tags.extend(tags::build("source", folder.split(['/', '\\'])));
    }
    tags
}

/// This computer's name, unless `SENSEI_SECRETS_HOSTNAME` is set.
fn host_name() -> String {
    let name = std::env::var("SENSEI_SECRETS_HOSTNAME")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| gethostname::gethostname().to_string_lossy().into_owned());
    let name = name.trim().to_lowercase();
    name.strip_suffix(".local").unwrap_or(&name).into()
}

fn prepare(path: &Path, control: &Control) -> Result<Payload> {
    let shown = path.display().to_string();
    let path = restore::absolute(path)?;
    let metadata = fs::metadata(&path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            anyhow::anyhow!("{shown} does not exist (to store text, use --text)")
        } else {
            anyhow::Error::new(error).context(format!("Cannot read {shown}"))
        }
    })?;
    let base = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let folder = path.parent().unwrap_or(&path).to_path_buf();
    if metadata.is_file() {
        let file = File::open(&path).with_context(|| format!("Cannot open {shown}"))?;
        return Ok(Payload {
            content: Box::new(file),
            file_name: base.context("The file has no name")?,
            kind: tags::TYPE_FILE,
            size: metadata.len(),
            folder,
        });
    }
    ensure!(
        metadata.is_dir(),
        "{shown} is not a regular file or a folder"
    );
    // An unnamed temporary file: it disappears even if Sensei is killed.
    let file = tempfile::tempfile().context("Cannot create a temporary file")?;
    let mut file = archive::pack(&path, file, archive::LIMITS, control)?;
    let size = file.metadata()?.len();
    file.rewind()?;
    Ok(Payload {
        content: Box::new(file),
        file_name: format!("{}.zip", base.unwrap_or_else(|| "folder".into())),
        kind: tags::TYPE_FOLDER,
        size,
        folder,
    })
}
