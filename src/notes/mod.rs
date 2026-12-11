//! Markdown notes kept in a note-taking app. Sensei does not store the text.

mod commands;
pub mod config;
pub(crate) mod notion;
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

/// Copy a Notion token left in the keychain into the encrypted catalog, then delete it.
///
/// The catalog is saved before the keychain entry is removed. A missing keychain
/// is left untouched when the catalog already has the token.
pub(crate) fn adopt_keychain_token(
    id: &str,
    mut connection: config::Connection,
) -> Result<config::Connection> {
    if connection.provider != "notion" {
        return Ok(connection);
    }
    if connection
        .settings
        .get("token")
        .is_some_and(|token| !token.is_empty())
    {
        return Ok(connection);
    }
    let Some(token) = notion::legacy_keychain_token(id)? else {
        return Ok(connection);
    };
    connection.settings.insert("token".into(), token);
    let mut config = config::Config::open()?;
    if config.connections.contains_key(id) {
        config.replace(id, connection.clone())?;
        config.save()?;
        notion::forget_token(id);
    }
    Ok(connection)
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

/// A note's date in local time for display, or `-` when unknown.
pub fn local_time(date: Option<chrono::DateTime<chrono::Utc>>) -> String {
    date.map(|date| {
        date.with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string()
    })
    .unwrap_or_else(|| "-".into())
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
