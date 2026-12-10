use super::{Catalog, SCHEMA_VERSION};
use anyhow::{Context, Result, ensure};
use fs4::FileExt;
use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write as _},
    path::Path,
    time::Duration,
};
use zeroize::Zeroizing;

type Key = Zeroizing<[u8; 32]>;
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

pub(super) fn open_stored(path: &Path) -> Result<Catalog> {
    let directory = crate::paths::sensei_dir()?;
    // The credential is shared by catalogs opened by the same user.
    open(path, &directory.join("sensei.db.lock"), |encrypted| {
        catalog_key(!encrypted)
    })
}

pub(super) fn export_key(file: &Path) -> Result<()> {
    let directory = crate::paths::sensei_dir()?;
    let _lock = lock_catalog(&directory.join("sensei.db.lock"))?;
    let key = catalog_key(false)?;
    verify_catalog_key(&directory.join("sensei.db"), &key)?;
    write_key_file(file, &key)
}

pub(super) fn restore_key(file: &Path, replace: bool) -> Result<()> {
    #[cfg(target_os = "linux")]
    ensure!(
        std::env::var_os("SENSEI_CATALOG_KEY").is_none(),
        "Unset SENSEI_CATALOG_KEY before importing into the credential store"
    );
    let key = read_key_file(file)?;
    let directory = crate::paths::sensei_dir()?;
    let _lock = lock_catalog(&directory.join("sensei.db.lock"))?;
    import_key(&directory.join("sensei.db"), &credential()?, &key, replace)
}

fn read_key_file(file: &Path) -> Result<Key> {
    let file = File::open(file).context("Cannot open the catalog key file")?;
    // Read one byte more than the longest valid file (64 hex digits and CRLF).
    let mut contents = Zeroizing::new(Vec::with_capacity(68));
    file.take(67)
        .read_to_end(&mut contents)
        .context("Cannot read the catalog key file")?;
    let hex = contents
        .strip_suffix(b"\r\n")
        .or_else(|| contents.strip_suffix(b"\n"))
        .unwrap_or(&contents);
    parse_hex_key(hex).context("Invalid catalog key file")
}

fn write_key_file(file: &Path, key: &Key) -> Result<()> {
    let parent = file
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::Builder::new()
        .prefix(".sensei-key-")
        .tempfile_in(parent)
        .context("Cannot create a temporary catalog key file")?;
    let mut hex = Zeroizing::new(String::with_capacity(65));
    append_hex_key(&mut hex, key)?;
    hex.push('\n');
    temporary
        .write_all(hex.as_bytes())
        .context("Cannot write the catalog key")?;
    temporary
        .as_file()
        .sync_all()
        .context("Cannot sync the catalog key file")?;
    temporary.persist_noclobber(file).with_context(|| {
        format!(
            "Cannot create key file {} without overwriting it",
            file.display()
        )
    })?;
    Ok(())
}

fn import_key(path: &Path, entry: &keyring::Entry, key: &Key, replace: bool) -> Result<()> {
    verify_catalog_key(path, key)?;
    if let Some(stored) = read_key(entry)? {
        if *stored == **key {
            return Ok(());
        }
        ensure!(
            replace,
            "A different catalog key is already stored; back it up before importing with --replace"
        );
    }
    save_key(entry, key)
}

fn catalog_key(create: bool) -> Result<Key> {
    // Headless Linux sessions may not have a Secret Service.
    #[cfg(target_os = "linux")]
    if let Some(value) = std::env::var_os("SENSEI_CATALOG_KEY") {
        let value = Zeroizing::new(value.into_encoded_bytes());
        return parse_hex_key(&value).context("Invalid SENSEI_CATALOG_KEY");
    }

    let entry = credential()?;
    if let Some(key) = read_key(&entry)? {
        return Ok(key);
    }
    ensure!(create, "No Sensei catalog key found");
    let mut key = Key::new([0; 32]);
    SystemRandom::new()
        .fill(key.as_mut())
        .map_err(|_| anyhow::anyhow!("Cannot generate the Sensei catalog key"))?;
    save_key(&entry, &key)?;
    Ok(key)
}

fn credential() -> Result<keyring::Entry> {
    keyring::Entry::new("com.iwonderdesigns.sensei", "catalog-key")
        .context("Cannot access the Sensei catalog credential")
}

fn read_key(entry: &keyring::Entry) -> Result<Option<Key>> {
    match entry.get_secret() {
        Ok(secret) => {
            let secret = Zeroizing::new(secret);
            let mut key = Key::new([0; 32]);
            ensure!(
                secret.len() == key.len(),
                "Invalid Sensei catalog key length"
            );
            key.copy_from_slice(&secret);
            Ok(Some(key))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error)
            .context("Cannot read the Sensei catalog key from the system credential store"),
    }
}

fn save_key(entry: &keyring::Entry, key: &Key) -> Result<()> {
    entry
        .set_secret(key.as_ref())
        .context("Cannot save the Sensei catalog key in the system credential store")
}

fn parse_hex_key(hex: &[u8]) -> Result<Key> {
    let hex = std::str::from_utf8(hex).context("Expected 64 hexadecimal characters")?;
    ensure!(
        hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Expected 64 hexadecimal characters"
    );
    let mut key = Key::new([0; 32]);
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)?;
    }
    Ok(key)
}

fn append_hex_key(text: &mut String, key: &Key) -> Result<()> {
    for byte in key.iter() {
        write!(text, "{byte:02x}")?;
    }
    Ok(())
}

fn key_literal(key: &Key) -> Result<Zeroizing<String>> {
    // SQLCipher accepts a 256-bit raw key as a hex blob literal inside a string.
    let mut literal = Zeroizing::new(String::with_capacity(67));
    literal.push_str("x'");
    append_hex_key(&mut literal, key)?;
    literal.push('\'');
    Ok(literal)
}

pub(super) fn open(
    path: &Path,
    lock_path: &Path,
    get_key: impl FnOnce(bool) -> Result<Key>,
) -> Result<Catalog> {
    let parent = path
        .parent()
        .context("Sensei catalog path has no directory")?;
    fs::create_dir_all(parent).context("Cannot create Sensei configuration directory")?;
    let _lock = lock_catalog(lock_path)?;
    let header = catalog_header(path)?;
    let legacy = header.as_ref() == Some(SQLITE_HEADER);
    let key = get_key(header.is_some() && !legacy)?;
    let literal = key_literal(&key)?;

    if legacy {
        // Resolve links so replacing the database also removes its old directory entry.
        let source = path
            .canonicalize()
            .context("Cannot resolve the plaintext catalog path")?;
        encrypt_legacy(&source, &literal).context("Cannot migrate the plaintext Sensei catalog")?;
    }
    let flags = if header.is_some() {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    };
    let connection = open_keyed(path, &literal, flags)
        .context("Cannot unlock the Sensei catalog; check that its original key is available")?;
    Catalog::from_connection(connection)
}

fn lock_catalog(path: &Path) -> Result<File> {
    let parent = path
        .parent()
        .context("Sensei catalog lock path has no directory")?;
    fs::create_dir_all(parent).context("Cannot create Sensei configuration directory")?;
    // Serialize key changes, file replacement, and initialization across launches.
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .context("Cannot open the Sensei catalog lock")?;
    FileExt::lock(&lock).context("Cannot lock the Sensei catalog")?;
    Ok(lock)
}

fn catalog_header(path: &Path) -> Result<Option<[u8; 16]>> {
    let mut header = [0; 16];
    match File::open(path) {
        Ok(mut file) if file.metadata()?.len() > 0 => {
            file.read_exact(&mut header)
                .context("Cannot read the Sensei catalog header")?;
            Ok(Some(header))
        }
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context("Cannot read the Sensei catalog"),
    }
}

fn verify_catalog_key(path: &Path, key: &Key) -> Result<()> {
    if catalog_header(path)?.is_some_and(|header| &header != SQLITE_HEADER) {
        let literal = key_literal(key)?;
        open_keyed(path, &literal, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .context("This key cannot open the local encrypted catalog")?;
    }
    Ok(())
}

fn connect(path: &Path, flags: OpenFlags) -> Result<Connection> {
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(connection)
}

fn open_keyed(path: &Path, key: &str, flags: OpenFlags) -> Result<Connection> {
    let connection = connect(path, flags)?;
    connection.pragma_update(None, "key", key)?;
    // Setting the key does not validate it; the first page read does.
    connection.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
    Ok(connection)
}

fn encrypt_legacy(path: &Path, key: &str) -> Result<()> {
    let parent = path
        .parent()
        .context("Plaintext catalog path has no directory")?;
    let encrypted = tempfile::Builder::new()
        .prefix(".sensei-encrypted-")
        .tempfile_in(parent)?
        .into_temp_path();
    let destination = encrypted
        .to_str()
        .context("Invalid encrypted catalog path")?;
    let mut source = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    source.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    // Checkpoint any plaintext WAL and let SQLite clean up its own sidecar files.
    let mode: String = source.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))?;
    ensure!(
        mode == "delete",
        "Cannot close the plaintext catalog journal"
    );
    source.execute(
        "ATTACH DATABASE ?1 AS encrypted KEY ?2",
        params![destination, key],
    )?;
    let transaction = source.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    let version: i64 = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        version <= SCHEMA_VERSION,
        "This Sensei catalog requires a newer version of Sensei"
    );
    let application_id: i64 =
        transaction.pragma_query_value(None, "application_id", |row| row.get(0))?;
    transaction.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))?;
    let has_sequence: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE name = 'sqlite_sequence')",
        [],
        |row| row.get(0),
    )?;
    if has_sequence {
        // Preserve high-water marks even when the highest recording IDs were deleted.
        transaction.execute_batch(
            "DELETE FROM encrypted.sqlite_sequence;
             INSERT INTO encrypted.sqlite_sequence SELECT * FROM main.sqlite_sequence;",
        )?;
    }
    let schema = Some(rusqlite::DatabaseName::Attached("encrypted"));
    transaction.pragma_update(schema, "user_version", version)?;
    transaction.pragma_update(schema, "application_id", application_id)?;
    transaction.commit()?;
    source.execute_batch("DETACH DATABASE encrypted")?;

    let verified = open_keyed(encrypted.as_ref(), key, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String =
        verified.pragma_query_value(None, "integrity_check", |row| row.get(0))?;
    ensure!(
        integrity == "ok",
        "Encrypted catalog failed its integrity check: {integrity}"
    );
    drop(verified);
    OpenOptions::new()
        .write(true)
        .open(destination)?
        .sync_all()?;

    // Windows cannot replace a database file while SQLite still has it open.
    #[cfg(windows)]
    drop(source);
    encrypted
        .persist(path)
        .context("Cannot replace the plaintext catalog")?;
    #[cfg(not(windows))]
    drop(source);
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_file_round_trips_without_overwriting() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("catalog.key");
        let key = Key::new([0xab; 32]);
        write_key_file(&file, &key).unwrap();
        assert!(write_key_file(&file, &Key::new([1; 32])).is_err());
        assert_eq!(*read_key_file(&file).unwrap(), *key);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        fs::write(&file, "a".repeat(67)).unwrap();
        assert!(read_key_file(&file).is_err());
    }

    #[test]
    fn import_only_replaces_a_stored_key_with_permission_and_a_matching_catalog() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = directory.path().join("sensei.db");
        let entry =
            keyring::Entry::new_with_credential(Box::<keyring::mock::MockCredential>::default());
        let original = Key::new([2; 32]);
        let imported = Key::new([1; 32]);
        import_key(&catalog, &entry, &original, false).unwrap();
        drop(Catalog::open_for_tests(&catalog).unwrap());

        assert!(import_key(&catalog, &entry, &imported, false).is_err());
        assert!(import_key(&catalog, &entry, &Key::new([3; 32]), true).is_err());
        assert_eq!(*read_key(&entry).unwrap().unwrap(), *original);
        import_key(&catalog, &entry, &imported, true).unwrap();
        import_key(&catalog, &entry, &imported, false).unwrap();
        assert_eq!(*read_key(&entry).unwrap().unwrap(), *imported);
    }
}
