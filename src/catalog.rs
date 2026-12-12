use crate::transcription::Segment;
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};

mod connections;
mod encryption;
pub mod knowledge;
mod memories;

pub use connections::{StoredConnection, StoredConnections};
pub(crate) use memories::{MemoryHit, MemoryVersion};

const SCHEMA_VERSION: i64 = 7;

pub struct Catalog(Connection);

#[derive(Debug)]
pub struct Recording {
    pub id: i64,
    pub path: PathBuf,
    pub recorded_at: String,
    pub date_basis: String,
    pub duration: f64,
    pub size: u64,
    pub source: Option<String>,
    pub status: String,
    /// Optional display name; the file name is shown when unset.
    pub name: Option<String>,
}

impl Catalog {
    pub fn open_default() -> Result<Self> {
        let path = Self::default_path()?;
        // Integration tests run a debug binary against a temporary catalog and
        // must not read or write the login keychain. A release binary always
        // uses the stored key, so a known key never protects real data.
        if cfg!(debug_assertions)
            && std::env::var_os("SENSEI_CATALOG").is_some_and(|p| !p.is_empty())
        {
            return Self::open_with_test_key(&path);
        }
        Self::open(&path)
    }

    /// The catalog file, unless `SENSEI_CATALOG` points at another one.
    pub fn default_path() -> Result<PathBuf> {
        if let Some(path) = std::env::var_os("SENSEI_CATALOG").filter(|path| !path.is_empty()) {
            return Ok(PathBuf::from(path));
        }
        Ok(crate::paths::sensei_dir()?.join("sensei.db"))
    }

    /// Open `path` with the fixed test key. Debug builds use this for
    /// `SENSEI_CATALOG` so a test never reads or writes the login keychain.
    pub fn open_with_test_key(path: &Path) -> Result<Self> {
        encryption::open(
            path,
            &path.with_extension("db.lock"),
            |_| Ok([1; 32].into()),
        )
    }

    pub fn open(path: &Path) -> Result<Self> {
        encryption::open_stored(path)
    }

    pub fn export_key(file: &Path) -> Result<()> {
        encryption::export_key(file)
    }

    pub fn import_key(file: &Path, replace: bool) -> Result<()> {
        encryption::restore_key(file, replace)
    }

    #[cfg(any(test, feature = "screenshots"))]
    pub(crate) fn open_for_tests(path: &Path) -> Result<Self> {
        Self::open_with_test_key(path)
    }

    fn from_connection(mut connection: Connection) -> Result<Self> {
        connection.pragma_update(None, "foreign_keys", true)?;
        // Serialize first-run migrations with other Sensei processes.
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: i64 = transaction.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            version <= SCHEMA_VERSION,
            "This Sensei catalog requires a newer version of Sensei"
        );
        if version == 0 {
            transaction.execute_batch(
                "CREATE TABLE record_recordings (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    path TEXT NOT NULL UNIQUE,
                    recorded_at TEXT NOT NULL,
                    date_basis TEXT NOT NULL,
                    duration REAL NOT NULL,
                    size INTEGER NOT NULL,
                    source TEXT,
                    status TEXT NOT NULL
                );
                CREATE TABLE record_metadata (
                    recording_id INTEGER NOT NULL REFERENCES record_recordings(id) ON DELETE CASCADE,
                    key TEXT NOT NULL CHECK(length(trim(key)) > 0),
                    value TEXT NOT NULL,
                    PRIMARY KEY(recording_id, key)
                );
                PRAGMA user_version = 1;"
            )?;
        }
        if version <= 1 {
            transaction.execute_batch(
                "ALTER TABLE record_recordings ADD COLUMN name TEXT;
                PRAGMA user_version = 2;",
            )?;
        }
        if version <= 2 {
            transaction.execute_batch(
                "CREATE TABLE record_transcript_segments (
                    recording_id INTEGER NOT NULL REFERENCES record_recordings(id) ON DELETE CASCADE,
                    sequence INTEGER NOT NULL,
                    start REAL NOT NULL,
                    end REAL NOT NULL,
                    text TEXT NOT NULL,
                    PRIMARY KEY(recording_id, sequence)
                );
                PRAGMA user_version = 3;",
            )?;
        }
        if version <= 3 {
            transaction.execute_batch(
                "CREATE TABLE config_connections (
                    kind TEXT NOT NULL,
                    id TEXT NOT NULL,
                    provider TEXT NOT NULL,
                    is_default INTEGER NOT NULL CHECK(is_default IN (0, 1)),
                    PRIMARY KEY(kind, id)
                );
                CREATE UNIQUE INDEX config_one_default
                    ON config_connections(kind) WHERE is_default = 1;
                CREATE TABLE config_connection_settings (
                    kind TEXT NOT NULL,
                    id TEXT NOT NULL,
                    key TEXT NOT NULL,
                    value TEXT NOT NULL,
                    PRIMARY KEY(kind, id, key),
                    FOREIGN KEY(kind, id) REFERENCES config_connections(kind, id) ON DELETE CASCADE
                );
                CREATE TABLE config_preferences (
                    kind TEXT NOT NULL,
                    key TEXT NOT NULL,
                    value TEXT NOT NULL,
                    PRIMARY KEY(kind, key)
                );
                PRAGMA user_version = 4;",
            )?;
        }
        if version <= 4 {
            transaction.execute_batch(
                "CREATE TABLE notes_entries (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    body TEXT NOT NULL
                );
                ALTER TABLE record_recordings ADD COLUMN transcript_note_id INTEGER
                    REFERENCES notes_entries(id);
                CREATE UNIQUE INDEX record_transcript_note
                    ON record_recordings(transcript_note_id) WHERE transcript_note_id IS NOT NULL;
                CREATE TRIGGER record_delete_transcript_note AFTER DELETE ON record_recordings
                    WHEN OLD.transcript_note_id IS NOT NULL
                BEGIN
                    DELETE FROM notes_entries WHERE id = OLD.transcript_note_id;
                END;
                PRAGMA user_version = 5;",
            )?;
            let mut statement = transaction
                .prepare("SELECT DISTINCT recording_id FROM record_transcript_segments")?;
            for id in statement.query_map([], |row| row.get(0))? {
                Self::write_transcript_note(&transaction, id?)?;
            }
        }
        if version <= 5 {
            transaction.execute_batch(
                "CREATE TABLE memory_entries (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    text TEXT NOT NULL,
                    scope TEXT,
                    revision INTEGER NOT NULL DEFAULT 1,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    embedding_model TEXT NOT NULL,
                    embedding BLOB NOT NULL
                 );
                 CREATE INDEX memory_entries_model_scope ON memory_entries(embedding_model, scope);
                 PRAGMA user_version = 6;",
            )?;
        }
        if version < 7 {
            transaction.execute_batch(include_str!("catalog/knowledge.sql"))?;
        }
        transaction.commit()?;
        Ok(Self(connection))
    }

    pub fn list(&self) -> Result<Vec<Recording>> {
        let mut statement = self.0.prepare(
            "SELECT id, path, recorded_at, date_basis, duration, size, source, status, name
             FROM record_recordings ORDER BY recorded_at DESC, id DESC",
        )?;
        Ok(statement
            .query_map([], |row| {
                Ok(Recording {
                    id: row.get(0)?,
                    path: PathBuf::from(row.get::<_, String>(1)?),
                    recorded_at: row.get(2)?,
                    date_basis: row.get(3)?,
                    duration: row.get(4)?,
                    size: row.get(5)?,
                    source: row.get(6)?,
                    status: row.get(7)?,
                    name: row.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn import(&mut self, path: &Path) -> Result<i64> {
        self.store(path, None, None)
    }

    pub fn captured(
        &mut self,
        path: &Path,
        started: DateTime<Utc>,
        source: &str,
        partial: bool,
        name: Option<&str>,
    ) -> Result<i64> {
        self.store(path, Some((started, source, partial)), name)
    }

    fn store(
        &mut self,
        path: &Path,
        capture: Option<(DateTime<Utc>, &str, bool)>,
        name: Option<&str>,
    ) -> Result<i64> {
        let name = name.map(str::trim).filter(|name| !name.is_empty());
        let path = std::fs::canonicalize(path)
            .with_context(|| format!("Cannot access {}", path.display()))?;
        let path_text = path
            .to_str()
            .context("Recording path is not valid Unicode")?;
        let wav = hound::WavReader::open(&path).context("Cannot read WAV recording")?;
        let spec = wav.spec();
        ensure!(
            spec.sample_rate > 0 && spec.channels > 0,
            "Invalid WAV format"
        );
        let duration = wav.duration() as f64 / spec.sample_rate as f64;
        let file = std::fs::metadata(&path)?;
        let size = i64::try_from(file.len()).context("Recording is too large to catalog")?;
        let (date, basis, source, status) = match capture {
            Some((date, source, partial)) => (
                date,
                "capture",
                Some(source),
                if partial { "partial" } else { "complete" },
            ),
            None => match filename_date(&path) {
                Some(date) => (date, "filename", None, "imported"),
                None => (
                    file.created().or_else(|_| file.modified())?.into(),
                    "filesystem estimate",
                    None,
                    "imported",
                ),
            },
        };
        let transaction = self.0.transaction()?;
        if capture.is_some() {
            // Explicit replacement starts a new identity; annotations belong to the old audio.
            transaction.execute("DELETE FROM record_recordings WHERE path = ?1", [path_text])?;
        }
        transaction.execute(
            "INSERT INTO record_recordings(path, recorded_at, date_basis, duration, size, source, status, name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(path) DO UPDATE SET duration = excluded.duration, size = excluded.size",
            params![path_text, date.to_rfc3339(), basis, duration, size, source, status, name],
        )?;
        let id = transaction.query_row(
            "SELECT id FROM record_recordings WHERE path = ?1",
            [path_text],
            |r| r.get(0),
        )?;
        transaction.commit()?;
        Ok(id)
    }

    pub fn discover(&mut self, directory: &Path) -> Result<usize> {
        if !directory.exists() {
            return Ok(0);
        }
        let mut count = 0;
        for entry in std::fs::read_dir(directory)
            .with_context(|| format!("Cannot scan {}", directory.display()))?
        {
            let path = entry?.path();
            if filename_stamp(&path).is_some() && path.is_file() && self.import(&path).is_ok() {
                count += 1;
            }
        }
        Ok(count)
    }

    pub fn metadata(&self, id: i64) -> Result<Vec<(String, String)>> {
        let mut statement = self.0.prepare(
            "SELECT key, value FROM record_metadata WHERE recording_id = ?1 ORDER BY key",
        )?;
        Ok(statement
            .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn transcript(&self, id: i64) -> Result<Vec<Segment>> {
        let mut statement = self.0.prepare(
            "SELECT start, end, text FROM record_transcript_segments
             WHERE recording_id = ?1 ORDER BY sequence",
        )?;
        Ok(statement
            .query_map([id], |row| {
                Ok(Segment {
                    start: row.get(0)?,
                    end: row.get(1)?,
                    text: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn has_transcript(&self, id: i64) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM record_transcript_segments WHERE recording_id = ?1)",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn transcript_note(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row(
                "SELECT notes_entries.body FROM record_recordings
                 JOIN notes_entries ON notes_entries.id = record_recordings.transcript_note_id
                 WHERE record_recordings.id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn save_transcript(&mut self, id: i64, segments: &[Segment]) -> Result<()> {
        ensure!(!segments.is_empty(), "No speech detected");
        let transaction = self.0.transaction()?;
        transaction.execute(
            "DELETE FROM record_transcript_segments WHERE recording_id = ?1",
            [id],
        )?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO record_transcript_segments(recording_id, sequence, start, end, text)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (sequence, segment) in segments.iter().enumerate() {
                insert.execute(params![
                    id,
                    sequence,
                    segment.start,
                    segment.end,
                    segment.text
                ])?;
            }
        }
        Self::write_transcript_note(&transaction, id)?;
        transaction.commit()?;
        Ok(())
    }

    fn write_transcript_note(connection: &Connection, id: i64) -> Result<()> {
        let note_id: i64 = connection.query_row(
            "INSERT INTO notes_entries(id, body)
             SELECT transcript_note_id, (
                 SELECT coalesce(group_concat(
                     nullif(trim(text, char(9, 10, 11, 12, 13, 32)), ''), ' ' ORDER BY sequence
                 ), '')
                 FROM record_transcript_segments WHERE recording_id = ?1
             )
             FROM record_recordings WHERE id = ?1
             ON CONFLICT(id) DO UPDATE SET body = excluded.body
             RETURNING id",
            [id],
            |row| row.get(0),
        )?;
        connection.execute(
            "UPDATE record_recordings SET transcript_note_id = ?2 WHERE id = ?1",
            params![id, note_id],
        )?;
        Ok(())
    }

    pub fn set_metadata(&self, id: i64, key: &str, value: &str) -> Result<()> {
        let key = key.trim();
        if key.is_empty() {
            bail!("Metadata key cannot be empty");
        }
        self.0.execute(
            "INSERT INTO record_metadata(recording_id, key, value) VALUES (?1, ?2, ?3)
             ON CONFLICT(recording_id, key) DO UPDATE SET value = excluded.value",
            params![id, key, value],
        )?;
        Ok(())
    }

    /// Set or clear (with an empty name) a recording's display name.
    pub fn set_name(&self, id: i64, name: &str) -> Result<()> {
        let name = name.trim();
        let changed = self.0.execute(
            "UPDATE record_recordings SET name = ?2 WHERE id = ?1",
            params![id, (!name.is_empty()).then_some(name)],
        )?;
        ensure!(changed == 1, "Recording is no longer in the catalog");
        Ok(())
    }

    /// Remove a recording, its metadata, and its transcript from the catalog.
    /// The audio file is left untouched; callers decide what happens to it.
    pub fn remove(&self, id: i64) -> Result<()> {
        self.0
            .execute("DELETE FROM record_recordings WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn delete_metadata(&self, id: i64, key: &str) -> Result<()> {
        self.0.execute(
            "DELETE FROM record_metadata WHERE recording_id = ?1 AND key = ?2",
            params![id, key],
        )?;
        Ok(())
    }
}

fn filename_stamp(path: &Path) -> Option<NaiveDateTime> {
    if !path.extension()?.eq_ignore_ascii_case("wav") {
        return None;
    }
    let name = path.file_stem()?.to_str()?.strip_prefix("sensei-")?;
    let stamp = name.get(..17)?;
    let suffix = name.get(17..)?;
    if !suffix.is_empty()
        && !suffix
            .strip_prefix('-')
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d-%H%M%S").ok()
}

fn filename_date(path: &Path) -> Option<DateTime<Utc>> {
    Some(
        Local
            .from_local_datetime(&filename_stamp(path)?)
            .earliest()?
            .with_timezone(&Utc),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wav(path: &Path) {
        let mut writer = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 2,
                sample_rate: 48000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..960 {
            writer.write_sample(0_i16).unwrap();
        }
        writer.finalize().unwrap();
    }

    #[test]
    fn discovery_is_idempotent_and_missing_files_keep_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sensei-2026-12-09-143052-1.wav");
        wav(&path);
        wav(&dir.path().join("other.wav"));
        std::fs::write(dir.path().join("sensei-2026-12-09-143053.wav"), b"invalid").unwrap();
        let db = dir.path().join("config/sensei.db");
        let mut catalog = Catalog::open_for_tests(&db).unwrap();
        catalog.discover(dir.path()).unwrap();
        catalog.discover(dir.path()).unwrap();
        let rows = catalog.list().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].date_basis, "filename");
        assert!((rows[0].duration - 0.01).abs() < 1e-9);
        let id = rows[0].id;
        catalog.set_metadata(id, "project", "one").unwrap();
        catalog.set_metadata(id, "project", "two").unwrap();
        assert!(catalog.set_metadata(id, "  ", "bad").is_err());
        drop(catalog);
        std::fs::remove_file(path).unwrap();
        let catalog = Catalog::open_for_tests(&db).unwrap();
        assert_eq!(
            catalog.metadata(id).unwrap(),
            vec![("project".into(), "two".into())]
        );
        assert_eq!(catalog.list().unwrap().len(), 1);
        catalog.delete_metadata(id, "project").unwrap();
        assert!(catalog.metadata(id).unwrap().is_empty());
    }

    #[test]
    fn import_and_capture_replacement_preserve_correct_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("custom.wav");
        wav(&path);
        let mut catalog = Catalog::open_for_tests(&dir.path().join("sensei.db")).unwrap();
        let id = catalog.import(&path).unwrap();
        assert_eq!(catalog.import(&path).unwrap(), id);
        assert_eq!(catalog.list().unwrap()[0].date_basis, "filesystem estimate");
        catalog.set_metadata(id, "notes", "old audio").unwrap();
        let segments = [Segment {
            start: 0.25,
            end: 1.75,
            text: "Bonjour !".into(),
        }];
        catalog.save_transcript(id, &segments).unwrap();
        assert!(catalog.save_transcript(id, &[]).is_err());
        assert_eq!(catalog.transcript(id).unwrap(), segments);
        assert_eq!(
            catalog.transcript_note(id).unwrap().as_deref(),
            Some("Bonjour !")
        );
        let new_id = catalog
            .captured(&path, Utc::now(), "system", false, None)
            .unwrap();
        assert_ne!(id, new_id);
        assert!(catalog.metadata(new_id).unwrap().is_empty());
        assert!(!catalog.has_transcript(id).unwrap());
        assert!(!catalog.has_transcript(new_id).unwrap());
        assert!(catalog.transcript_note(new_id).unwrap().is_none());
        assert!(catalog.save_transcript(id, &segments).is_err());
        let notes: i64 = catalog
            .0
            .query_row("SELECT count(*) FROM notes_entries", [], |row| row.get(0))
            .unwrap();
        assert_eq!(notes, 0);
        assert_eq!(catalog.list().unwrap()[0].status, "complete");
        catalog
            .captured(&path, Utc::now(), "both", true, Some("  Standup  "))
            .unwrap();
        assert_eq!(catalog.list().unwrap()[0].status, "partial");
        assert_eq!(catalog.list().unwrap()[0].name.as_deref(), Some("Standup"));
        assert!(catalog.import(&dir.path().join("missing.wav")).is_err());
        catalog
            .0
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        assert!(Catalog::open_for_tests(&dir.path().join("sensei.db")).is_err());
    }

    #[test]
    fn names_removal_and_v1_migration() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sensei.db");
        // A catalog created by the first schema version, with existing data.
        let legacy = Connection::open(&db).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE record_recordings (
                    id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL UNIQUE,
                    recorded_at TEXT NOT NULL, date_basis TEXT NOT NULL, duration REAL NOT NULL,
                    size INTEGER NOT NULL, source TEXT, status TEXT NOT NULL);
                CREATE TABLE record_metadata (
                    recording_id INTEGER NOT NULL REFERENCES record_recordings(id) ON DELETE CASCADE,
                    key TEXT NOT NULL CHECK(length(trim(key)) > 0), value TEXT NOT NULL,
                    PRIMARY KEY(recording_id, key));
                INSERT INTO record_recordings VALUES
                    (7, '/old.wav', '2026-01-01T00:00:00+00:00', 'capture', 1.0, 10, 'system', 'complete');
                INSERT INTO record_metadata VALUES (7, 'speaker', 'A');
                PRAGMA user_version = 1;",
            )
            .unwrap();
        drop(legacy);
        let catalog = Catalog::open_for_tests(&db).unwrap();
        let rows = catalog.list().unwrap();
        assert_eq!((rows[0].id, rows[0].name.as_deref()), (7, None));
        catalog.set_name(7, "  Weekly sync ").unwrap();
        assert_eq!(
            catalog.list().unwrap()[0].name.as_deref(),
            Some("Weekly sync")
        );
        catalog.set_name(7, "   ").unwrap();
        assert_eq!(catalog.list().unwrap()[0].name, None);
        assert!(catalog.set_name(99, "x").is_err());
        catalog.remove(7).unwrap();
        assert!(catalog.list().unwrap().is_empty());
        assert!(catalog.metadata(7).unwrap().is_empty());
        drop(catalog);
        // Reopening an up-to-date catalog is a no-op.
        Catalog::open_for_tests(&db).unwrap();
    }

    #[test]
    fn v5_migration_adds_memory_storage_and_keeps_existing_notes() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sensei.db");
        let catalog = Catalog::open_for_tests(&db).unwrap();
        catalog
            .0
            .execute_batch(
                "DROP TABLE memory_entries;
                 INSERT INTO notes_entries (body) VALUES ('An existing note');
                 PRAGMA user_version = 5;",
            )
            .unwrap();
        drop(catalog);

        let catalog = Catalog::open_for_tests(&db).unwrap();
        let note: String = catalog
            .0
            .query_row("SELECT body FROM notes_entries", [], |row| row.get(0))
            .unwrap();
        assert_eq!(note, "An existing note");
        let version = catalog
            .add_memory("A new memory", None, "test", &[1.0])
            .unwrap();
        assert_eq!(version.revision, 1);
    }

    #[test]
    fn v4_migration_backfills_transcript_notes_and_resaving_updates_the_same_note() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sensei.db");
        let mut legacy = Catalog::open_for_tests(&db).unwrap();
        let audio = dir.path().join("audio.wav");
        wav(&audio);
        let id = legacy.import(&audio).unwrap();
        legacy
            .0
            .execute_batch(
                "DROP TABLE memory_entries;
                 DROP TRIGGER record_delete_transcript_note;
                 DROP INDEX record_transcript_note;
                 ALTER TABLE record_recordings DROP COLUMN transcript_note_id;
                 DROP TABLE notes_entries;
                 PRAGMA user_version = 4;",
            )
            .unwrap();
        legacy
            .0
            .execute(
                "INSERT INTO record_transcript_segments VALUES
                    (?1, 1, 1.0, 2.0, ' 世界'),
                    (?1, 0, 0.0, 1.0, ' Bonjour! ')",
                [id],
            )
            .unwrap();
        let mut segments = legacy.transcript(id).unwrap();
        drop(legacy);

        let mut catalog = Catalog::open_for_tests(&db).unwrap();
        assert_eq!(catalog.transcript(id).unwrap(), segments);
        assert_eq!(
            catalog.transcript_note(id).unwrap().as_deref(),
            Some("Bonjour! 世界")
        );
        let note_id = |catalog: &Catalog| {
            catalog
                .0
                .query_row(
                    "SELECT transcript_note_id FROM record_recordings WHERE id = ?1",
                    [id],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        let original_note_id = note_id(&catalog);
        segments[0].text = " Hello,\nthere! ".into();
        catalog.save_transcript(id, &segments).unwrap();
        assert_eq!(catalog.transcript(id).unwrap(), segments);
        assert_eq!(
            catalog.transcript_note(id).unwrap().as_deref(),
            Some("Hello,\nthere! 世界")
        );
        assert_eq!(note_id(&catalog), original_note_id);
    }

    #[test]
    fn plaintext_catalog_is_replaced_with_verified_encrypted_data() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sensei.db");
        let audio = dir.path().join("audio.wav");
        wav(&audio);
        let mut legacy = Catalog::from_connection(Connection::open(&db).unwrap()).unwrap();
        let mode: String = legacy
            .0
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let id = legacy.import(&audio).unwrap();
        let segments = [Segment {
            start: 0.0,
            end: 1.0,
            text: "Private transcript".into(),
        }];
        legacy.save_transcript(id, &segments).unwrap();
        legacy.set_name(id, "Private title").unwrap();
        legacy.set_metadata(id, "speaker", "Alice").unwrap();
        legacy
            .0
            .execute("UPDATE sqlite_sequence SET seq = 41", [])
            .unwrap();
        drop(legacy);

        let mut catalog = Catalog::open_for_tests(&db).unwrap();
        assert_eq!(catalog.transcript(id).unwrap(), segments);
        assert_eq!(
            catalog.transcript_note(id).unwrap().as_deref(),
            Some("Private transcript")
        );
        assert_eq!(
            catalog.list().unwrap()[0].name.as_deref(),
            Some("Private title")
        );
        assert_eq!(catalog.metadata(id).unwrap()[0].1, "Alice");
        let next_audio = dir.path().join("next.wav");
        wav(&next_audio);
        assert_eq!(catalog.import(&next_audio).unwrap(), 42);
        drop(catalog);

        let bytes = std::fs::read(&db).unwrap();
        let transcript = b"Private transcript";
        assert!(!bytes.starts_with(b"SQLite format 3\0"));
        assert!(
            !bytes
                .windows(transcript.len())
                .any(|window| window == transcript)
        );
        assert!(!db.with_extension("db-wal").exists());
        assert!(!db.with_extension("db-shm").exists());
        assert!(
            encryption::open(&db, &db.with_extension("db.lock"), |encrypted| {
                assert!(encrypted);
                Ok([2; 32].into())
            })
            .is_err()
        );
        assert_eq!(std::fs::read(&db).unwrap(), bytes);
        assert_eq!(
            Catalog::open_for_tests(&db)
                .unwrap()
                .transcript(id)
                .unwrap(),
            segments
        );
    }

    #[test]
    fn failed_encryption_migration_keeps_the_plaintext_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sensei.db");
        let legacy = Connection::open(&db).unwrap();
        legacy
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(legacy);
        let original = std::fs::read(&db).unwrap();

        assert!(Catalog::open_for_tests(&db).is_err());
        assert_eq!(std::fs::read(&db).unwrap(), original);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn metadata_is_scoped_to_recording() {
        let dir = tempfile::tempdir().unwrap();
        let mut catalog = Catalog::open_for_tests(&dir.path().join("sensei.db")).unwrap();
        let a = dir.path().join("a.wav");
        let b = dir.path().join("b.wav");
        wav(&a);
        wav(&b);
        let a = catalog.import(&a).unwrap();
        let b = catalog.import(&b).unwrap();
        catalog.set_metadata(a, "speaker", "A").unwrap();
        catalog.set_metadata(b, "speaker", "B").unwrap();
        assert_eq!(catalog.metadata(a).unwrap()[0].1, "A");
        assert_eq!(catalog.metadata(b).unwrap()[0].1, "B");
    }
}
