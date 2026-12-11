//! The vault connections this computer uses. They live in the Sensei catalog
//! as identifiers only; signing in is left to the provider's own tools.
//!
//! An existing `secrets.json` is imported the first time Sensei opens it, then
//! renamed to `secrets.json.imported` and never read again. The `store` tool's
//! own file is still read when the user asks to import it.

use super::provider::Settings;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

const VERSION: u32 = 2;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub provider: String,
    #[serde(default)]
    pub settings: Settings,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub version: u32,
    pub default: String,
    pub connections: BTreeMap<String, Connection>,
    /// The coding agent in an imported `store` configuration. Sensei keeps its
    /// own choice with its general settings instead.
    #[serde(skip_serializing)]
    pub agent: Option<Agent>,
    /// The last naming guidance given for a batch rename.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub rename_guidance: String,
    #[serde(skip_serializing_if = "is_default")]
    pub tui_view: TuiView,
}

/// Grouping and sort order of the item list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TuiView {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub grouping: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sort_by: String,
    #[serde(skip_serializing_if = "is_default")]
    pub descending: bool,
}

/// A coding agent as `store` records it: a known one by name, or a command.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Agent {
    pub preset: String,
    pub command: String,
    pub args: Vec<String>,
}

impl Agent {
    /// The same choice as Sensei records it.
    pub fn general(self) -> Option<crate::agent::Agent> {
        if !self.preset.is_empty() {
            return Some(crate::agent::Agent::Named(self.preset));
        }
        if self.command.is_empty() {
            return None;
        }
        let mut command = vec![self.command];
        command.extend(self.args);
        Some(crate::agent::Agent::from_command(command))
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// `secrets.json` beside the catalog, or the file `SENSEI_SECRETS_CONFIG`
/// named before connections moved into the catalog. Read once, on the first open.
fn legacy_path() -> Result<PathBuf> {
    if let Some(path) = env_path("SENSEI_SECRETS_CONFIG") {
        return Ok(path);
    }
    let catalog = crate::catalog::Catalog::default_path()?;
    let directory = catalog
        .parent()
        .context("Sensei catalog path has no directory")?;
    Ok(directory.join("secrets.json"))
}

/// Where the `store` command line tool keeps its configuration.
pub fn store_path() -> Result<PathBuf> {
    if let Some(path) = env_path("STORE_CONFIG") {
        return Ok(path);
    }
    let base = match env_path("XDG_CONFIG_HOME") {
        Some(path) => path,
        None => dirs::home_dir()
            .context("Cannot locate your home directory")?
            .join(".config"),
    };
    Ok(base.join("store").join("config.json"))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

impl Config {
    /// Read the saved connections, importing `secrets.json` the first time.
    pub fn open() -> Result<Self> {
        let mut catalog = crate::catalog::Catalog::open_default()?;
        catalog.import_file_once("secrets", &legacy_path()?, parse_legacy)?;
        Self::from_catalog(&catalog)
    }

    /// Write the connections and list preferences. The import marker stays set.
    pub fn save(&self) -> Result<()> {
        let mut catalog = crate::catalog::Catalog::open_default()?;
        catalog.import_file_once("secrets", &legacy_path()?, parse_legacy)?;
        catalog.write_settings("secrets", &self.stored(), &self.preference_map())
    }

    fn from_catalog(catalog: &crate::catalog::Catalog) -> Result<Self> {
        let stored = catalog.read_connections("secrets")?;
        let preferences = catalog.preferences("secrets")?;
        let mut config = Self {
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
            ..Self::default()
        };
        if let Some(guidance) = preferences.get("rename_guidance") {
            config.rename_guidance = guidance.clone();
        }
        config.tui_view = TuiView {
            grouping: preferences.get("grouping").cloned().unwrap_or_default(),
            sort_by: preferences.get("sort_by").cloned().unwrap_or_default(),
            descending: preferences
                .get("descending")
                .is_some_and(|value| value == "true"),
        };
        Ok(config)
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

    fn preference_map(&self) -> BTreeMap<String, String> {
        let mut preferences = BTreeMap::new();
        if !self.rename_guidance.is_empty() {
            preferences.insert("rename_guidance".into(), self.rename_guidance.clone());
        }
        if !self.tui_view.grouping.is_empty() {
            preferences.insert("grouping".into(), self.tui_view.grouping.clone());
        }
        if !self.tui_view.sort_by.is_empty() {
            preferences.insert("sort_by".into(), self.tui_view.sort_by.clone());
        }
        if self.tui_view.descending {
            preferences.insert("descending".into(), "true".into());
        }
        preferences
    }

    /// Read a JSON configuration. A missing file is an empty configuration.
    /// Used for the `store` tool's file and for the one-time secrets import.
    pub fn load(path: &Path) -> Result<Self> {
        let data = match fs::read(path) {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(error).with_context(|| format!("Cannot read {}", path.display()));
            }
        };
        parse_bytes(&data, &path.display().to_string())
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
            "Unknown connection {id:?}; available: {} (see `sensei secrets connection list`)",
            self.ids()
        )
    }

    /// Find a connection by id, or the default when no id is given.
    pub fn select(&self, id: Option<&str>) -> Result<(&str, &Connection)> {
        ensure!(!self.connections.is_empty(), NOT_CONFIGURED);
        let id = id.unwrap_or(&self.default);
        ensure!(
            !id.is_empty(),
            "No default connection is set; use --connection, or `sensei secrets connection default ID` (available: {})",
            self.ids()
        );
        self.ensure_known(id)?;
        self.connections
            .get_key_value(id)
            .map(|(id, connection)| (id.as_str(), connection))
            .context(NOT_CONFIGURED)
    }

    /// Add a connection. The first one becomes the default.
    pub fn add(&mut self, id: &str, connection: Connection) -> Result<()> {
        let valid = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        ensure!(
            id.bytes().next().is_some_and(valid)
                && id.bytes().all(|byte| valid(byte) || byte == b'-'),
            "Invalid connection id {id:?}: use lowercase letters, digits, and dashes, starting with a letter or digit"
        );
        ensure!(
            !self.connections.contains_key(id),
            "Connection {id:?} already exists; choose another id with --as, or remove it with `sensei secrets connection remove {id}`"
        );
        self.connections.insert(id.into(), connection);
        if self.default.is_empty() {
            self.default = id.into();
        }
        Ok(())
    }

    /// Remove a connection. If it was the default, the next one takes over.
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

    /// An unused id derived from a vault name.
    pub fn suggest_id(&self, vault: &str) -> String {
        let words: Vec<String> = vault
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        let base = if words.is_empty() {
            "vault".into()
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

    /// Copy connections and preferences from a `store` configuration.
    pub fn import(&mut self, store: Self) -> Result<()> {
        ensure!(
            self.connections.is_empty(),
            "Connections are already configured ({}); remove them before importing from store",
            self.ids()
        );
        ensure!(
            !store.connections.is_empty(),
            "store has no connections to import"
        );
        self.connections = store.connections;
        self.default = store.default;
        if self.rename_guidance.is_empty() {
            self.rename_guidance = store.rename_guidance;
        }
        if is_default(&self.tui_view) {
            self.tui_view = store.tui_view;
        }
        Ok(())
    }
}

fn parse_legacy(
    bytes: &[u8],
) -> Result<(crate::catalog::StoredConnections, BTreeMap<String, String>)> {
    let config = parse_bytes(bytes, "secrets.json")?;
    Ok((config.stored(), config.preference_map()))
}

fn parse_bytes(data: &[u8], label: &str) -> Result<Config> {
    let mut config: Config =
        serde_json::from_slice(data).with_context(|| format!("Cannot parse {label}"))?;
    ensure!(
        config.version <= VERSION,
        "{label} was written by a newer version"
    );
    if config.connections.is_empty() {
        // The original `store` format held a single unnamed connection.
        let single = serde_json::from_slice::<Connection>(data);
        if let Some(connection) = single.ok().filter(|single| !single.provider.is_empty()) {
            config.default = "default".into();
            config.connections.insert("default".into(), connection);
        }
    }
    Ok(config)
}

pub const NOT_CONFIGURED: &str =
    "Secrets are not set up on this computer; run `sensei secrets setup`";

#[cfg(test)]
mod tests {
    use super::*;

    fn load(contents: &str) -> Result<Config> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, contents).unwrap();
        Config::load(&path)
    }

    fn connection() -> Connection {
        Connection {
            provider: "1password".into(),
            settings: [("vault_id".to_string(), "v1".to_string())].into(),
        }
    }

    #[test]
    fn loads_the_original_single_connection_format() {
        let config =
            load(r#"{"version":1,"provider":"1password","settings":{"vault_id":"v1"}}"#).unwrap();
        assert_eq!(config.select(None).unwrap(), ("default", &connection()));
    }

    #[test]
    fn missing_empty_and_unsupported_files() {
        let dir = tempfile::tempdir().unwrap();
        for config in [
            Config::load(&dir.path().join("missing.json")).unwrap(),
            load(r#"{"version":2,"connections":{}}"#).unwrap(),
        ] {
            let error = config.select(None).unwrap_err().to_string();
            assert!(error.contains("sensei secrets setup"), "{error}");
        }
        assert!(load("not json").is_err());
        let newer = load(r#"{"version":3,"connections":{}}"#).unwrap_err();
        assert!(newer.to_string().contains("newer version"));
    }

    #[test]
    fn manages_connections_and_the_default() {
        let mut config = Config::default();
        config.add("work", connection()).unwrap();
        config.add("home", connection()).unwrap();
        assert_eq!(config.default, "work");
        for id in ["Bad ID", "", "-x", "work"] {
            assert!(config.add(id, connection()).is_err(), "{id}");
        }
        assert_eq!(config.select(Some("home")).unwrap().0, "home");
        assert!(config.select(Some("nope")).is_err());
        assert!(config.set_default("nope").is_err());
        config.set_default("home").unwrap();
        config.remove("home").unwrap();
        assert_eq!(config.default, "work");
        config.remove("work").unwrap();
        assert!(config.default.is_empty() && config.remove("work").is_err());
    }

    #[test]
    fn suggests_unused_ids() {
        let mut config = Config::default();
        assert_eq!(config.suggest_id("Team  Vault (EU)"), "team-vault-eu");
        assert_eq!(config.suggest_id("项目"), "vault");
        config.add("shared", connection()).unwrap();
        config.add("shared-2", connection()).unwrap();
        assert_eq!(config.suggest_id("Shared"), "shared-3");
    }

    #[test]
    fn round_trips_every_setting_from_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sensei.db");
        let mut store = load(
            r#"{"version":2,"default":"work",
                "connections":{"work":{"provider":"1password","settings":{"vault_id":"v1"}}},
                "agent":{"command":"gemini","args":["--acp"]},
                "renameGuidance":"kebab-case",
                "tuiView":{"grouping":"tag","sortBy":"updated","descending":true}}"#,
        )
        .unwrap();
        assert_eq!(store.tui_view.sort_by, "updated");
        let mut config = Config::default();
        config.import(store.clone()).unwrap();
        let mut catalog = crate::catalog::Catalog::open_with_test_key(&path).unwrap();
        catalog
            .write_settings("secrets", &config.stored(), &config.preference_map())
            .unwrap();
        let agent = store.agent.take().unwrap().general().unwrap();
        assert_eq!(agent.name(), "gemini --acp");
        assert_eq!(Config::from_catalog(&catalog).unwrap(), store);
        // Importing never replaces connections that are already in use.
        assert!(config.import(store).is_err());
        assert!(Config::default().import(Config::default()).is_err());
    }

    #[test]
    fn going_back_to_default_preferences_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut catalog =
            crate::catalog::Catalog::open_with_test_key(&dir.path().join("sensei.db")).unwrap();
        let mut config = Config::default();
        config.add("work", connection()).unwrap();
        config.rename_guidance = "kebab-case".into();
        config.tui_view = TuiView {
            grouping: "tag".into(),
            sort_by: "updated".into(),
            descending: true,
        };
        catalog
            .write_settings("secrets", &config.stored(), &config.preference_map())
            .unwrap();
        config.rename_guidance.clear();
        config.tui_view = TuiView::default();
        catalog
            .write_settings("secrets", &config.stored(), &config.preference_map())
            .unwrap();
        let saved = Config::from_catalog(&catalog).unwrap();
        assert!(saved.rename_guidance.is_empty());
        assert_eq!(saved.tui_view, TuiView::default());
    }
}
