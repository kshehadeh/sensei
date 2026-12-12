//! Connection settings stored in the encrypted catalog.
//!
//! New Sensei settings go in these tables. A Notion integration token is stored
//! with its connection because the catalog is encrypted. The catalog key stays
//! in the OS keychain, and so do credentials for other connections.
//! `config.toml` remains the hand-edited recordings and agent file.

use super::Catalog;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

const MIGRATED: &str = "migrated";

/// One saved connection. A Notion connection includes its integration token.
/// Settings never include note text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct StoredConnection {
    pub provider: String,
    pub settings: BTreeMap<String, String>,
}

impl std::fmt::Debug for StoredConnection {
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
            .debug_struct("StoredConnection")
            .field("provider", &self.provider)
            .field("settings", &settings)
            .finish()
    }
}

/// Every connection of one kind, such as `notes` or `secrets`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredConnections {
    pub default_id: String,
    pub connections: BTreeMap<String, StoredConnection>,
}

impl Catalog {
    pub fn read_connections(&self, kind: &str) -> Result<StoredConnections> {
        read_connections(&self.0, kind)
    }

    pub fn preferences(&self, kind: &str) -> Result<BTreeMap<String, String>> {
        let mut statement = self.0.prepare(
            "SELECT key, value FROM config_preferences WHERE kind = ?1 AND key != ?2 ORDER BY key",
        )?;
        let rows = statement.query_map(params![kind, MIGRATED], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        rows.collect::<Result<_, _>>()
            .context("Cannot read saved settings")
    }

    /// Replace this kind's connections and preferences. A preference missing
    /// from `preferences` is removed. The import marker is left in place.
    pub fn write_settings(
        &mut self,
        kind: &str,
        connections: &StoredConnections,
        preferences: &BTreeMap<String, String>,
    ) -> Result<()> {
        let transaction = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        write_connections(&transaction, kind, connections)?;
        // A preference left out has gone back to its default, so drop its old value.
        transaction
            .execute(
                "DELETE FROM config_preferences WHERE kind = ?1 AND key != ?2",
                params![kind, MIGRATED],
            )
            .context("Cannot replace saved settings")?;
        for (key, value) in preferences {
            if key == MIGRATED {
                bail!("The import marker is not a setting");
            }
            set_preference(&transaction, kind, key, value)?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Import `file` the first time this kind is opened, then stop reading it.
    ///
    /// A missing file only records that the import has run. A parse error
    /// leaves the file and the marker untouched so the next run can try again.
    /// After a successful import the file is renamed to `name.imported`.
    pub fn import_file_once(
        &mut self,
        kind: &str,
        file: &Path,
        load: impl FnOnce(&[u8]) -> Result<(StoredConnections, BTreeMap<String, String>)>,
    ) -> Result<()> {
        if self.imported(kind)? {
            return Ok(());
        }
        let bytes = match fs::read(file) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(error).with_context(|| format!("Cannot read {}", file.display()));
            }
        };
        let parsed = bytes.as_deref().map(load).transpose()?;
        let transaction = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if preference(&transaction, kind, MIGRATED)?.as_deref() == Some("1") {
            transaction.commit()?;
            return Ok(());
        }
        if let Some((connections, preferences)) = &parsed {
            write_connections(&transaction, kind, connections)?;
            for (key, value) in preferences {
                set_preference(&transaction, kind, key, value)?;
            }
        }
        set_preference(&transaction, kind, MIGRATED, "1")?;
        transaction.commit()?;
        if bytes.is_some() {
            let imported = imported_path(file);
            match fs::rename(file, &imported) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "Saved {} into the catalog but could not rename {}",
                            kind,
                            file.display()
                        )
                    });
                }
            }
        }
        Ok(())
    }

    fn imported(&self, kind: &str) -> Result<bool> {
        Ok(preference(&self.0, kind, MIGRATED)?.as_deref() == Some("1"))
    }
}

fn read_connections(db: &Connection, kind: &str) -> Result<StoredConnections> {
    let mut statement = db.prepare(
        "SELECT id, provider, is_default FROM config_connections WHERE kind = ?1 ORDER BY id",
    )?;
    let rows = statement.query_map(params![kind], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)? == 1,
        ))
    })?;
    let mut stored = StoredConnections::default();
    for row in rows {
        let (id, provider, default) = row.context("Cannot read a saved connection")?;
        if default {
            stored.default_id = id.clone();
        }
        stored.connections.insert(
            id,
            StoredConnection {
                provider,
                settings: BTreeMap::new(),
            },
        );
    }
    let mut settings = db.prepare(
        "SELECT id, key, value FROM config_connection_settings WHERE kind = ?1 ORDER BY id, key",
    )?;
    let rows = settings.query_map(params![kind], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (id, key, value) = row.context("Cannot read connection settings")?;
        if let Some(connection) = stored.connections.get_mut(&id) {
            connection.settings.insert(key, value);
        }
    }
    Ok(stored)
}

fn write_connections(db: &Connection, kind: &str, stored: &StoredConnections) -> Result<()> {
    if stored.connections.is_empty() {
        if !stored.default_id.is_empty() {
            bail!("A default connection needs a saved connection");
        }
    } else if !stored.connections.contains_key(&stored.default_id) {
        bail!(
            "The default connection {:?} is not saved",
            stored.default_id
        );
    }
    for (id, old) in read_connections(db, kind)?.connections {
        if stored.connections.get(&id) != Some(&old) {
            db.execute(
                "DELETE FROM knowledge_jobs WHERE kind=? AND conn=?",
                params![kind, id],
            )?;
        }
    }
    db.execute(
        "DELETE FROM config_connections WHERE kind = ?1",
        params![kind],
    )
    .context("Cannot replace saved connections")?;
    for (id, connection) in &stored.connections {
        db.execute(
            "INSERT INTO config_connections (kind, id, provider, is_default) VALUES (?1, ?2, ?3, ?4)",
            params![
                kind,
                id,
                connection.provider,
                i64::from(id == &stored.default_id)
            ],
        )?;
        for (key, value) in &connection.settings {
            db.execute(
                "INSERT INTO config_connection_settings (kind, id, key, value) VALUES (?1, ?2, ?3, ?4)",
                params![kind, id, key, value],
            )?;
        }
    }
    Ok(())
}

fn preference(db: &Connection, kind: &str, key: &str) -> Result<Option<String>> {
    db.query_row(
        "SELECT value FROM config_preferences WHERE kind = ?1 AND key = ?2",
        params![kind, key],
        |row| row.get(0),
    )
    .optional()
    .context("Cannot read a saved setting")
}

fn set_preference(db: &Connection, kind: &str, key: &str, value: &str) -> Result<()> {
    db.execute(
        "INSERT INTO config_preferences (kind, key, value) VALUES (?1, ?2, ?3)
         ON CONFLICT(kind, key) DO UPDATE SET value = excluded.value",
        params![kind, key, value],
    )
    .context("Cannot save a setting")?;
    Ok(())
}

fn imported_path(file: &Path) -> PathBuf {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    file.with_file_name(format!("{name}.imported"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> StoredConnections {
        let mut connections = BTreeMap::new();
        connections.insert(
            "work".into(),
            StoredConnection {
                provider: "1password".into(),
                settings: [("vault_id".into(), "v1".into())].into(),
            },
        );
        StoredConnections {
            default_id: "work".into(),
            connections,
        }
    }

    #[test]
    fn imports_a_file_once_and_then_ignores_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sensei.db");
        let file = dir.path().join("secrets.json");
        fs::write(&file, b"ok").unwrap();
        let mut catalog = Catalog::open_with_test_key(&db).unwrap();
        catalog
            .import_file_once("secrets", &file, |_| {
                let mut preferences = BTreeMap::new();
                preferences.insert("rename_guidance".into(), "kebab".into());
                Ok((sample(), preferences))
            })
            .unwrap();
        assert!(!file.exists());
        assert!(dir.path().join("secrets.json.imported").is_file());
        assert_eq!(catalog.read_connections("secrets").unwrap(), sample());
        assert_eq!(
            catalog
                .preferences("secrets")
                .unwrap()
                .get("rename_guidance"),
            Some(&"kebab".into())
        );

        fs::write(&file, b"again").unwrap();
        catalog
            .import_file_once("secrets", &file, |_| {
                panic!("a finished import must not read the file")
            })
            .unwrap();
        assert!(file.is_file());
        assert_eq!(catalog.read_connections("secrets").unwrap(), sample());
    }

    #[test]
    fn a_failed_import_keeps_the_file_and_tries_again() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sensei.db");
        let file = dir.path().join("notes.json");
        fs::write(&file, b"bad").unwrap();
        let mut catalog = Catalog::open_with_test_key(&db).unwrap();
        assert!(
            catalog
                .import_file_once("notes", &file, |_| bail!("Cannot parse"))
                .is_err()
        );
        assert!(file.is_file());
        catalog
            .import_file_once("notes", &file, |_| Ok((sample(), BTreeMap::new())))
            .unwrap();
        assert!(!file.exists());
        assert_eq!(
            catalog.read_connections("notes").unwrap().default_id,
            "work"
        );
    }

    #[test]
    fn a_missing_file_still_counts_as_imported() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sensei.db");
        let file = dir.path().join("secrets.json");
        let mut catalog = Catalog::open_with_test_key(&db).unwrap();
        catalog
            .import_file_once("secrets", &file, |_| panic!("no file"))
            .unwrap();
        catalog
            .import_file_once("secrets", &file, |_| panic!("already imported"))
            .unwrap();
        assert!(
            catalog
                .read_connections("secrets")
                .unwrap()
                .connections
                .is_empty()
        );
    }
}
