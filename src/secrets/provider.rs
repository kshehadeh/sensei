//! The boundary between Sensei and a third-party vault such as 1Password.

use crate::{
    console::Console,
    process::{Control, Input},
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::{collections::BTreeMap, fmt, ops::Deref};
use zeroize::Zeroizing;

/// A connection's saved settings. For a vault they are identifiers and never
/// include credentials.
pub type Settings = BTreeMap<String, String>;

/// A value read from a vault. It is wiped when dropped and never printed by
/// debug output.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
}
impl Deref for Secret {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}
impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

/// How an item's content can be retrieved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A single file.
    Document,
    /// Free-form note text.
    Note,
    /// Structured fields, such as a login.
    Fields,
}

/// Vault metadata, without any secret values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub title: String,
    /// The provider's category for display, such as "Login".
    pub category: String,
    pub kind: Kind,
    pub tags: Vec<String>,
    pub created: Option<DateTime<Utc>>,
    pub updated: Option<DateTime<Utc>>,
}

/// A field on a structured item, without its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub section: String,
}

/// An item plus the metadata needed to retrieve its content.
#[derive(Clone, Debug)]
pub struct Detail {
    pub item: Item,
    pub description: String,
    pub file_name: Option<String>,
    pub fields: Vec<Field>,
}

/// File content to create or replace.
pub struct Document<'a> {
    pub title: &'a str,
    pub file_name: &'a str,
    pub tags: &'a [String],
    /// Changed only when given.
    pub description: Option<&'a str>,
    pub content: Input,
}

/// Note text to create or replace.
pub struct Note<'a> {
    pub title: &'a str,
    pub tags: &'a [String],
    /// Changed only when given.
    pub description: Option<&'a str>,
    pub text: &'a str,
}

/// An item that now exists in the vault.
#[derive(Debug)]
pub struct Created {
    pub id: Option<String>,
    /// Why a later step, such as setting the description, did not complete.
    pub incomplete: Option<String>,
}

/// One line of a status report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
    pub fix: Option<String>,
}

impl Check {
    pub fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            ok: true,
            detail: detail.into(),
            fix: None,
        }
    }
    pub fn failed(name: &'static str, detail: impl Into<String>, fix: Option<String>) -> Self {
        Self {
            name,
            ok: false,
            detail: detail.into(),
            fix,
        }
    }
}

/// A connection to one vault. Calls block and may wait for the user to
/// authorize access, so the workspace must not make them while drawing.
pub trait Provider: Send {
    /// Check connectivity without writing to the vault, reporting each result
    /// as soon as it is known.
    fn status(&self, report: &mut dyn FnMut(Check));
    /// Metadata for every item in the vault.
    fn list_items(&self) -> Result<Vec<Item>>;
    fn get_item(&self, id: &str) -> Result<Detail>;
    /// An error means nothing was created.
    fn create_document(&self, document: Document) -> Result<Created>;
    /// Replace a document's content, file name, title, and tags together.
    fn update_document(&self, id: &str, document: Document) -> Result<()>;
    /// An error means nothing was created.
    fn create_note(&self, note: Note) -> Result<Created>;
    /// Replace a note's text, title, and tags, keeping its other fields.
    fn update_note(&self, id: &str, note: Note) -> Result<()>;
    fn rename_item(&self, id: &str, title: &str) -> Result<()>;
    fn delete_item(&self, id: &str) -> Result<()>;
    /// Replace an item's tags, and its description when given.
    fn update_metadata(&self, id: &str, description: Option<&str>, tags: &[String]) -> Result<()>;
    /// Write a document's file to `path`, readable only by the user.
    fn download_document(&self, id: &str, path: &std::path::Path) -> Result<()>;
    fn read_note(&self, id: &str) -> Result<Secret>;
    fn read_field(&self, id: &str, field_id: &str) -> Result<Secret>;
    /// A private link that opens the item in the provider's own app. It does
    /// not grant access to anyone.
    fn item_link(&self, id: &str) -> Result<String>;
}

/// Questions a provider may ask while a connection is added.
pub trait SetupUi {
    /// Ask for one of `options`, returning its index.
    fn choose(&mut self, prompt: &str, options: &[String]) -> Result<usize>;
    fn info(&mut self, text: &str);
}

impl SetupUi for Console {
    fn choose(&mut self, prompt: &str, options: &[String]) -> Result<usize> {
        Console::choose(self, prompt, options)
    }
    fn info(&mut self, text: &str) {
        Console::info(self, text);
    }
}

/// Setup answers already given on the command line.
#[derive(Clone, Debug, Default)]
pub struct Preset {
    pub account: Option<String>,
    pub vault: Option<String>,
}

/// A supported vault provider.
pub struct Definition {
    pub name: &'static str,
    pub display_name: &'static str,
    /// What happens to deleted items.
    pub deletion: &'static str,
    /// Choose and verify a vault, returning the settings to save.
    pub setup: fn(&mut dyn SetupUi, &Preset, Control) -> Result<Settings>,
    pub open: fn(&Settings, Control) -> Result<Box<dyn Provider>>,
    /// Describe a vault, such as `1Password vault "Shared"`.
    pub describe: fn(&Settings) -> String,
}

pub const PROVIDERS: &[Definition] = &[super::onepassword::DEFINITION];

pub fn lookup(name: &str) -> Option<&'static Definition> {
    PROVIDERS.iter().find(|definition| definition.name == name)
}

pub fn names() -> String {
    PROVIDERS
        .iter()
        .map(|definition| definition.name)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_not_printed_by_debug_output() {
        let secret: Secret = serde_json::from_str("\"hunter2\"").unwrap();
        assert_eq!(&*secret, "hunter2");
        assert_eq!(format!("{secret:?}"), "[redacted]");
    }
}
