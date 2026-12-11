//! Stores files, folders, and text in a vault.

use super::{
    archive, edit,
    provider::{Created, Document, Item, Kind, Note, Provider},
    restore, safe_file_name, tags,
};
use crate::process::{Cancelled, Control, Input};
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

/// Which item receives the content.
pub enum Target {
    /// The item of that name, if it may be replaced, or else a new one.
    Named,
    /// A new item; no other may have the name.
    New,
    /// The item with this ID, which must still have the name.
    Replace(String),
}

pub struct Keep {
    pub name: String,
    pub source: Source,
    /// The user's labels, short or full.
    pub tags: Vec<String>,
    /// Changed only when given.
    pub description: Option<String>,
    pub target: Target,
}

pub struct Kept {
    pub id: Option<String>,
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
    let name = edit::valid_name(&request.name)?;
    let labels = tags::normalize_labels(&request.tags)?;
    let description = request.description.as_deref();
    let find = |kind: &str| match &request.target {
        Target::Named => find_existing(vault, name, kind),
        Target::New => ensure_unused(vault, name).map(|()| None),
        Target::Replace(id) => find_replaceable(vault, id, name, kind).map(Some),
    };
    let result = match request.source {
        Source::Path(path) => {
            let payload = prepare(&path, control)?;
            let existing = find(payload.kind)?;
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
            let existing = find(tags::TYPE_TEXT)?;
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
                    Some(item) => vault
                        .update_note(&item.id, note)
                        .map(|()| Saved::update(item)),
                    None => vault.create_note(note).map(Saved::create),
                }
            };
            saved.map(|saved| (tags::TYPE_TEXT, size, saved))
        }
    };
    let (kind, size, saved) = result.map_err(|error| {
        if error.is::<Cancelled>() {
            error.context("Canceled while saving; check whether the item was already saved")
        } else {
            error
        }
    })?;
    Ok(Kept {
        id: saved.id,
        name: name.into(),
        kind,
        size,
        created: saved.created,
        incomplete: saved.incomplete,
    })
}

struct Saved {
    id: Option<String>,
    created: bool,
    incomplete: Option<String>,
}

impl Saved {
    fn create(created: Created) -> Self {
        Self {
            id: created.id,
            created: true,
            incomplete: created.incomplete,
        }
    }
    fn update(item: &Item) -> Self {
        Self {
            id: Some(item.id.clone()),
            created: false,
            incomplete: None,
        }
    }
}

fn save_document(
    vault: &dyn Provider,
    existing: Option<&Item>,
    document: Document,
) -> Result<Saved> {
    Ok(match existing {
        Some(item) => {
            vault.update_document(&item.id, document)?;
            Saved::update(item)
        }
        None => Saved::create(vault.create_document(document)?),
    })
}

/// What kind of content may replace the item's, if any may.
pub fn replaceable_kind(item: &Item) -> Option<&'static str> {
    if !item.tags.iter().any(|tag| tag == tags::MANAGED) {
        return None;
    }
    match item.kind {
        Kind::Fields => None,
        Kind::Note => Some(tags::TYPE_TEXT),
        Kind::Document => match tags::type_of(&item.tags) {
            Some(tags::TYPE_TEXT) => Some(tags::TYPE_TEXT),
            Some(tags::TYPE_FOLDER) => Some(tags::TYPE_FOLDER),
            Some(tags::TYPE_FILE) | None => Some(tags::TYPE_FILE),
            Some(_) => None,
        },
    }
}

fn ensure_unused(vault: &dyn Provider, name: &str) -> Result<()> {
    let items = vault.list_items()?;
    ensure!(
        items.iter().all(|item| item.title != name),
        "{name:?} already exists in the vault; choose a different name"
    );
    Ok(())
}

/// Check again that the chosen item is the one the user saw.
fn find_replaceable(vault: &dyn Provider, id: &str, name: &str, kind: &str) -> Result<Item> {
    let item = vault.get_item(id)?.item;
    ensure!(
        item.id == id && item.title == name && replaceable_kind(&item) == Some(kind),
        "The item changed or is no longer a replaceable {kind}; refresh and try again"
    );
    Ok(item)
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
