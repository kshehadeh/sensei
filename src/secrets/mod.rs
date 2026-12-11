//! Keeps files, folders, and text in a third-party vault. Compatible with
//! items created by the `store` command line tool.

mod archive;
mod commands;
pub mod config;
mod console;
pub mod edit;
pub mod keep;
mod onepassword;
mod process;
pub mod provider;
pub mod pull;
mod restore;
pub mod tags;

pub use commands::run;
pub use process::{Cancelled, Control};
pub use restore::{absolute as absolute_path, resolve as resolve_destination};

use anyhow::{Context, Result, ensure};
use provider::{Item, Kind, Provider};
use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Items with a `store/` tag that match every filter, sorted by title.
pub fn discover(provider: &dyn Provider, filters: &[String]) -> Result<Vec<Item>> {
    let mut items = provider.list_items()?;
    items.retain(|item| tags::discoverable(&item.tags) && tags::matches_all(&item.tags, filters));
    items.sort_by(|a, b| (&a.title, &a.id).cmp(&(&b.title, &b.id)));
    Ok(items)
}

/// Open the vault a connection points at.
pub fn open(connection: &config::Connection, control: Control) -> Result<Box<dyn Provider>> {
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

/// Hand a link to the system, which opens it in an app or a browser.
pub fn open_link(link: &str, control: &Control) -> Result<()> {
    let (program, args): (_, &[&str]) = if cfg!(target_os = "macos") {
        ("open", &[])
    } else if cfg!(windows) {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else {
        ("xdg-open", &[])
    };
    let mut child = Command::new(program)
        .args(args)
        .arg(link)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Cannot open the link with {program}"))?;
    // Some systems keep the opener running for as long as the browser it
    // started, so stop watching after it has had time to report a failure.
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(3) && !control.is_cancelled() {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "{program} could not open the link");
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Describe where a connection points, for messages.
pub fn describe(connection: &config::Connection) -> String {
    match definition(connection) {
        Ok(definition) => (definition.describe)(&connection.settings),
        Err(_) => connection.provider.clone(),
    }
}

/// The content type shown to users.
pub fn type_label(item: &Item) -> String {
    let recorded = || tags::type_of(&item.tags).map(String::from);
    match item.kind {
        Kind::Document => recorded().unwrap_or_else(|| tags::TYPE_FILE.into()),
        Kind::Note => recorded().unwrap_or_else(|| "note".into()),
        Kind::Fields => item.category.to_lowercase(),
    }
}

/// The user's own labels in short form, without automatic metadata.
pub fn labels(item: &Item) -> Vec<&str> {
    let mut labels: Vec<&str> = item
        .tags
        .iter()
        .filter(|tag| tags::is_store(tag) && !tags::is_meta(tag))
        .map(|tag| tags::short(tag))
        .collect();
    labels.sort_unstable();
    labels
}

/// The computer that last stored the item.
pub fn host(item: &Item) -> Option<&str> {
    tags::meta_value(&item.tags, "host")
}

/// The folder the item came from. Tags drop a path's leading slash, so it is
/// restored unless the path starts with a drive letter.
pub fn source(item: &Item) -> Option<String> {
    tags::meta_value(&item.tags, "source").map(|source| {
        let first = source.split('/').next().unwrap_or(source);
        if first.ends_with(':') {
            source.into()
        } else {
            format!("/{source}")
        }
    })
}

/// Turn a title or stored name into a single path segment.
fn safe_file_name(name: &str) -> String {
    let safe: String = name
        .trim()
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .collect();
    if matches!(safe.as_str(), "" | "." | "..") {
        "item".into()
    } else {
        safe
    }
}

pub fn human_size(bytes: u64) -> String {
    let mut size = bytes as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB"] {
        if size < 1024.0 {
            break;
        }
        size /= 1024.0;
        unit = next;
    }
    if unit == "B" {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: Kind, category: &str, tags: &[&str]) -> Item {
        Item {
            id: "1".into(),
            title: "t".into(),
            category: category.into(),
            kind,
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            created: None,
            updated: None,
        }
    }

    #[test]
    fn describes_items_from_their_tags() {
        let folder = item(
            Kind::Document,
            "Document",
            &[
                "work",
                "store/z",
                "store/a/b",
                "store/meta/type/folder",
                "store/meta/source/Users/me",
            ],
        );
        assert_eq!(type_label(&folder), "folder");
        assert_eq!(labels(&folder), ["a/b", "z"]);
        assert_eq!(source(&folder).as_deref(), Some("/Users/me"));
        assert_eq!(host(&folder), None);
        assert_eq!(type_label(&item(Kind::Document, "Document", &[])), "file");
        assert_eq!(type_label(&item(Kind::Note, "Secure Note", &[])), "note");
        assert_eq!(type_label(&item(Kind::Fields, "Login", &[])), "login");
        let windows = item(Kind::Document, "", &["store/meta/source/C:/Users"]);
        assert_eq!(source(&windows).as_deref(), Some("C:/Users"));
    }

    #[test]
    fn formats_names_and_sizes() {
        assert_eq!(safe_file_name(" a/b:c\\d\n"), "a_b_c_d");
        assert_eq!(safe_file_name("a\nb"), "a_b");
        for empty in ["", " ", ".", ".."] {
            assert_eq!(safe_file_name(empty), "item");
        }
        for (bytes, text) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1536, "1.5 KiB"),
            (5 << 30, "5.0 GiB"),
        ] {
            assert_eq!(human_size(bytes), text);
        }
    }
}
