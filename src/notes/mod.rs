//! Markdown notes kept in a note-taking app. Sensei does not store the text.

mod apple;
mod commands;
pub mod config;
mod html;
pub mod provider;

pub use commands::run;
pub use provider::{Note, Summary};

use anyhow::{Context, Result};
use provider::{Provider, Summary as NoteSummary};

/// Open the notes a connection points at.
pub fn open(
    connection: &config::Connection,
    control: crate::process::Control,
) -> Result<Box<dyn Provider>> {
    (definition(connection)?.open)(&connection.settings, control)
}

pub(crate) fn definition(connection: &config::Connection) -> Result<&'static provider::Definition> {
    provider::lookup(&connection.provider).with_context(|| {
        format!(
            "Unknown provider {:?}; available: {}",
            connection.provider,
            provider::names()
        )
    })
}

/// Describe where a connection points, for messages.
pub fn describe(connection: &config::Connection) -> String {
    match definition(connection) {
        Ok(definition) => (definition.describe)(&connection.settings),
        Err(_) => connection.provider.clone(),
    }
}

/// Newest first, then by title, so the workspace and `list` agree.
pub fn sort(notes: &mut [NoteSummary]) {
    notes.sort_by(|left, right| {
        match (left.updated, right.updated) {
            (Some(left), Some(right)) => right.cmp(&left),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| left.title.to_lowercase().cmp(&right.title.to_lowercase()))
        .then_with(|| left.id.cmp(&right.id))
    });
}
