//! The boundary between Sensei and a note-taking app such as Notes.
//!
//! Sensei stores no note text. A provider lists the notes it is managing and
//! reads or writes them in its own app.

use crate::{console::Console, process::Control};
use anyhow::Result;
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// Identifiers that locate the notes. They never include note text.
pub type Settings = BTreeMap<String, String>;

/// A note, without its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub created: Option<DateTime<Utc>>,
    pub updated: Option<DateTime<Utc>>,
    /// The note-taking app is holding the text until the user unlocks it.
    pub locked: bool,
}

/// A note and its markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub summary: Summary,
    pub markdown: String,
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

/// A connection to one collection of notes. Calls block and may wait for the
/// user to allow control of the note-taking app, so the workspace must not
/// make them while drawing.
pub trait Provider: Send {
    /// Check access without changing anything, reporting each result as soon
    /// as it is known.
    fn status(&self, report: &mut dyn FnMut(Check));
    /// Every note this connection manages, without reading their text.
    fn list(&self) -> Result<Vec<Summary>>;
    fn read(&self, id: &str) -> Result<Note>;
    /// Create a note. An error means nothing was created.
    fn create(&self, title: &str, markdown: &str) -> Result<Summary>;
    /// Replace the title and markdown. The note must still have `updated`.
    fn update(
        &self,
        id: &str,
        updated: Option<DateTime<Utc>>,
        title: &str,
        markdown: &str,
    ) -> Result<()>;
    fn delete(&self, id: &str) -> Result<()>;
    /// Show the note in the note-taking app.
    fn show(&self, id: &str) -> Result<()>;
}

/// Questions a provider may ask while a connection is added.
pub trait SetupUi {
    /// Ask for one of `options`, returning its index.
    fn choose(&mut self, prompt: &str, options: &[String]) -> Result<usize>;
    fn info(&mut self, text: &str);
    /// Read a token. A terminal hides the input.
    fn secret(&mut self, prompt: &str) -> Result<Zeroizing<String>>;
}

impl SetupUi for Console {
    fn choose(&mut self, prompt: &str, options: &[String]) -> Result<usize> {
        Console::choose(self, prompt, options)
    }
    fn info(&mut self, text: &str) {
        Console::info(self, text);
    }
    fn secret(&mut self, prompt: &str) -> Result<Zeroizing<String>> {
        Console::read_text(self, prompt)
    }
}

/// Setup answers already given on the command line.
#[derive(Clone, Debug, Default)]
pub struct Preset {
    /// Notion page that will hold the Sensei database.
    pub parent: Option<String>,
    /// Connection id the token is stored under.
    pub connection_id: String,
}

/// A supported note-taking app.
pub struct Definition {
    pub name: &'static str,
    pub display_name: &'static str,
    /// What happens to deleted notes.
    pub deletion: &'static str,
    /// Choose and verify a collection of notes, returning the settings to save.
    pub setup: fn(&mut dyn SetupUi, &Preset, Control) -> Result<Settings>,
    pub open: fn(&Settings, Control) -> Result<Box<dyn Provider>>,
    /// Describe where the notes are, such as `Notion database "Sensei"`.
    pub describe: fn(&Settings) -> String,
    /// Forget a secret stored for this connection. The notes are not changed.
    pub forget: fn(&str),
}

pub const PROVIDERS: &[Definition] = &[super::notion::DEFINITION];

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
