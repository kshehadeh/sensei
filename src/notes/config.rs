//! The note connections this computer uses. They live in the encrypted catalog.
//! A Notion connection's settings include its integration token. The notes
//! themselves stay in Notion.
//!
//! An existing `notes.json` is imported the first time Sensei opens it, then
//! renamed to `notes.json.imported` and never read again.

use super::provider::Settings;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

const VERSION: u32 = 1;
fn parse_legacy(
    bytes: &[u8],
) -> Result<(
    crate::catalog::StoredConnections,
    std::collections::BTreeMap<String, String>,
)> {
    let config = parse_bytes(bytes, "notes.json")?;
    Ok((config.stored(), std::collections::BTreeMap::new()))
}

fn parse_bytes(data: &[u8], label: &str) -> Result<Config> {
    let config: Config =
        serde_json::from_slice(data).with_context(|| format!("Cannot parse {label}"))?;
    ensure!(
        config.version <= VERSION,
        "{label} was written by a newer version"
    );
    Ok(config)
}

const NOT_CONFIGURED: &str = "Notes are not set up. Run `sensei notes setup`";

/// Lowercase letters, digits, and dashes, starting with a letter or digit.
pub fn validate_id(id: &str) -> Result<()> {
    let valid = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    ensure!(
        id.bytes().next().is_some_and(valid) && id.bytes().all(|byte| valid(byte) || byte == b'-'),
        "Invalid connection id {id:?}: use lowercase letters, digits, and dashes, starting with a letter or digit"
    );
    Ok(())
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub provider: String,
    #[serde(default)]
    pub settings: Settings,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let settings: BTreeMap<&str, &str> = self
            .settings
            .iter()
            .map(|(key, value)| {
                (
                    key.as_str(),
                    if key == "token" {
                        "••••"
                    } else {
                        value.as_str()
                    },
                )
            })
            .collect();
        formatter
            .debug_struct("Connection")
            .field("provider", &self.provider)
            .field("settings", &settings)
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub version: u32,
    pub default: String,
    pub connections: BTreeMap<String, Connection>,
}

/// `notes.json` beside the catalog. Read once, on the first open.
fn legacy_path() -> Result<PathBuf> {
    let catalog = crate::catalog::Catalog::default_path()?;
    let directory = catalog
        .parent()
        .context("Sensei catalog path has no directory")?;
    Ok(directory.join("notes.json"))
}

impl Config {
    /// Read the saved connections, importing `notes.json` the first time.
    pub fn open() -> Result<Self> {
        let mut catalog = crate::catalog::Catalog::open_default()?;
        catalog.import_file_once("notes", &legacy_path()?, parse_legacy)?;
        Self::from_catalog(&catalog)
    }

    /// Write the connections. The import marker stays set.
    pub fn save(&self) -> Result<()> {
        let mut catalog = crate::catalog::Catalog::open_default()?;
        catalog.import_file_once("notes", &legacy_path()?, parse_legacy)?;
        catalog.write_settings("notes", &self.stored(), &std::collections::BTreeMap::new())
    }

    fn from_catalog(catalog: &crate::catalog::Catalog) -> Result<Self> {
        let stored = catalog.read_connections("notes")?;
        Ok(Self {
            version: VERSION,
            default: stored.default_id,
            connections: stored
                .connections
                .into_iter()
                .map(|(id, connection)| {
                    (
                        id,
                        Connection {
                            provider: connection.provider,
                            settings: connection.settings,
                        },
                    )
                })
                .collect(),
        })
    }

    fn stored(&self) -> crate::catalog::StoredConnections {
        crate::catalog::StoredConnections {
            default_id: self.default.clone(),
            connections: self
                .connections
                .iter()
                .map(|(id, connection)| {
                    (
                        id.clone(),
                        crate::catalog::StoredConnection {
                            provider: connection.provider.clone(),
                            settings: connection.settings.clone(),
                        },
                    )
                })
                .collect(),
        }
    }

    fn ids(&self) -> String {
        self.connections
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn ensure_known(&self, id: &str) -> Result<()> {
        if self.connections.contains_key(id) {
            return Ok(());
        }
        if self.connections.is_empty() {
            bail!(NOT_CONFIGURED);
        }
        bail!(
            "Unknown connection {id:?}; available: {} (see `sensei notes connection list`)",
            self.ids()
        )
    }

    /// Find a connection by id, or the default when no id is given.
    pub fn select(&self, id: Option<&str>) -> Result<(&str, &Connection)> {
        ensure!(!self.connections.is_empty(), NOT_CONFIGURED);
        let id = id.unwrap_or(&self.default);
        ensure!(
            !id.is_empty(),
            "No default connection is set; use --connection, or `sensei notes connection default ID` (available: {})",
            self.ids()
        );
        self.ensure_known(id)?;
        self.connections
            .get_key_value(id)
            .map(|(id, connection)| (id.as_str(), connection))
            .context(NOT_CONFIGURED)
    }

    /// Replace the settings of a connection that is already saved.
    pub fn replace(&mut self, id: &str, connection: Connection) -> Result<()> {
        self.ensure_known(id)?;
        self.connections.insert(id.into(), connection);
        Ok(())
    }

    /// Add a connection. The first one becomes the default.
    pub fn add(&mut self, id: &str, connection: Connection) -> Result<()> {
        validate_id(id)?;
        ensure!(
            !self.connections.contains_key(id),
            "Connection {id:?} already exists; choose another id with --as, or remove it with `sensei notes connection remove {id}`"
        );
        self.connections.insert(id.into(), connection);
        if self.default.is_empty() {
            self.default = id.into();
        }
        Ok(())
    }

    /// Remove a connection. If it was the default, the next one takes over.
    /// The notes themselves are not changed.
    pub fn remove(&mut self, id: &str) -> Result<()> {
        self.ensure_known(id)?;
        self.connections.remove(id);
        if self.default == id {
            self.default = self.connections.keys().next().cloned().unwrap_or_default();
        }
        Ok(())
    }

    pub fn set_default(&mut self, id: &str) -> Result<()> {
        self.ensure_known(id)?;
        self.default = id.into();
        Ok(())
    }

    /// An unused id derived from a name.
    pub fn suggest_id(&self, name: &str) -> String {
        let words: Vec<String> = name
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        let base = if words.is_empty() {
            "notion".into()
        } else {
            words.join("-")
        };
        let mut id = base.clone();
        let mut number = 2;
        while self.connections.contains_key(&id) {
            id = format!("{base}-{number}");
            number += 1;
        }
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection() -> Connection {
        Connection {
            provider: "notes".into(),
            settings: Settings::from([("account".into(), "iCloud".into())]),
        }
    }

    #[test]
    fn debug_hides_the_notion_token() {
        let connection = Connection {
            provider: "notion".into(),
            settings: Settings::from([
                ("token".into(), "ntn_secret".into()),
                ("database_id".into(), "db".into()),
            ]),
        };
        let rendered = format!("{connection:?}");
        assert!(rendered.contains("database_id"), "{rendered}");
        assert!(rendered.contains("\"db\""), "{rendered}");
        assert!(rendered.contains("••••"), "{rendered}");
        assert!(!rendered.contains("ntn_secret"), "{rendered}");
    }

    #[test]
    fn empty_bad_and_newer_legacy_files() {
        assert!(
            Config::default()
                .select(None)
                .unwrap_err()
                .to_string()
                .contains("setup")
        );
        let (empty, _) = parse_legacy(br#"{"version":1,"connections":{}}"#).unwrap();
        assert!(empty.connections.is_empty());
        assert!(parse_legacy(b"not json").is_err());
        assert!(
            parse_legacy(br#"{"version":2,"connections":{}}"#)
                .unwrap_err()
                .to_string()
                .contains("newer")
        );
    }

    #[test]
    fn connection_ids_are_checked() {
        for id in ["work", "notion-2", "9"] {
            validate_id(id).unwrap();
        }
        for id in ["", "Work", "-a", "a b", "a_b"] {
            assert!(validate_id(id).is_err(), "{id:?}");
        }
    }

    #[test]
    fn manages_connections_and_saves_a_private_file() {
        let mut config = Config::default();
        config.add("icloud", connection()).unwrap();
        config.add("local", connection()).unwrap();
        assert_eq!(config.default, "icloud");
        assert!(config.add("icloud", connection()).is_err());
        assert!(config.add("Bad", connection()).is_err());
        config.set_default("local").unwrap();
        assert_eq!(config.select(None).unwrap().0, "local");
        config.remove("local").unwrap();
        assert_eq!(config.default, "icloud");
        assert_eq!(config.suggest_id("On My Mac"), "on-my-mac");
        config.add("on-my-mac", connection()).unwrap();
        assert_eq!(config.suggest_id("On My Mac"), "on-my-mac-2");

        let dir = tempfile::tempdir().unwrap();
        let mut catalog =
            crate::catalog::Catalog::open_with_test_key(&dir.path().join("sensei.db")).unwrap();
        catalog
            .write_settings(
                "notes",
                &config.stored(),
                &std::collections::BTreeMap::new(),
            )
            .unwrap();
        config.version = VERSION;
        assert_eq!(Config::from_catalog(&catalog).unwrap(), config);
    }
}
