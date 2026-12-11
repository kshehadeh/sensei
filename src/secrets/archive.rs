//! Packs folders into ZIP files and extracts them without trusting them.

use super::process::{Cancelled, Control};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::Path,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

/// The most a folder may hold. Packing enforces it too, so that nothing is
/// stored that could not be restored.
#[derive(Clone, Copy)]
pub struct Limits {
    pub entries: usize,
    pub bytes: u64,
}

pub const LIMITS: Limits = Limits {
    entries: 100_000,
    bytes: 4 << 30,
};

/// Write the contents of `root`, including dotfiles and empty folders. Links
/// and special files are refused, so a restored folder is never missing
/// something silently.
pub fn pack<W: Write + Seek>(
    root: &Path,
    output: W,
    limits: Limits,
    control: &Control,
) -> Result<W> {
    let mut packer = Packer {
        zip: ZipWriter::new(output),
        limits,
        control,
    };
    packer.folder(root, "")?;
    Ok(packer.zip.finish()?)
}

struct Packer<'a, W: Write + Seek> {
    zip: ZipWriter<W>,
    /// What may still be added.
    limits: Limits,
    control: &'a Control,
}

impl<W: Write + Seek> Packer<'_, W> {
    fn folder(&mut self, folder: &Path, prefix: &str) -> Result<()> {
        let read = || format!("Cannot read {}", folder.display());
        let mut entries = fs::read_dir(folder)
            .with_context(read)?
            .collect::<io::Result<Vec<_>>>()
            .with_context(read)?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name();
            let name = name
                .to_str()
                .with_context(|| format!("The name of {} is not valid Unicode", path.display()))?;
            let name = format!("{prefix}{name}");
            safe_name(&name).with_context(|| format!("Cannot store {}", path.display()))?;
            ensure!(
                self.limits.entries > 0,
                "The folder has too many files to store"
            );
            self.limits.entries -= 1;
            let metadata = fs::symlink_metadata(&path)
                .with_context(|| format!("Cannot read {}", path.display()))?;
            let options = SimpleFileOptions::default().unix_permissions(mode(&metadata));
            if metadata.is_dir() {
                let name = format!("{name}/");
                self.zip.add_directory(
                    name.as_str(),
                    options.compression_method(CompressionMethod::Stored),
                )?;
                self.folder(&path, &name)?;
            } else if metadata.is_file() {
                // Content that does not compress can grow slightly, so leave
                // room before the point where the format needs larger fields.
                let large = metadata.len() >= 0xF000_0000;
                self.zip.start_file(
                    name.as_str(),
                    options
                        .compression_method(CompressionMethod::Deflated)
                        .large_file(large),
                )?;
                let mut file =
                    File::open(&path).with_context(|| format!("Cannot open {}", path.display()))?;
                let copied = copy(&mut file, &mut self.zip, self.limits.bytes, self.control)
                    .with_context(|| format!("Cannot store {}", path.display()))?;
                self.limits.bytes -= copied;
            } else {
                bail!(
                    "Cannot store {}: symlinks and special files are not supported",
                    path.display()
                );
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn mode(metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o777
}
#[cfg(not(unix))]
fn mode(metadata: &fs::Metadata) -> u32 {
    if metadata.is_dir() { 0o755 } else { 0o644 }
}

/// Copy everything from `input`, failing rather than passing `limit` bytes.
fn copy(
    input: &mut impl Read,
    output: &mut impl Write,
    limit: u64,
    control: &Control,
) -> Result<u64> {
    let mut buffer = zeroize::Zeroizing::new(vec![0; 64 * 1024]);
    let mut copied = 0;
    loop {
        if control.is_cancelled() {
            return Err(Cancelled.into());
        }
        let count = match input.read(&mut buffer) {
            Ok(0) => return Ok(copied),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        copied += count as u64;
        ensure!(copied <= limit, "The folder is over the size limit");
        output.write_all(&buffer[..count])?;
    }
}

/// Extract an archive into `destination`, which must not exist. Entries that
/// would land outside it, links, special files, and archives over the limits
/// are refused. Nothing is readable by other users.
pub fn extract(
    archive: &Path,
    destination: &Path,
    limits: Limits,
    control: &Control,
) -> Result<()> {
    let mut zip =
        ZipArchive::new(File::open(archive)?).context("Cannot open the folder archive")?;
    ensure!(
        zip.len() <= limits.entries,
        "The archive has {} entries, more than the limit of {}",
        zip.len(),
        limits.entries
    );
    private_folder(destination)?;
    let mut remaining = limits.bytes;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .context("Cannot read the folder archive")?;
        let name = entry.name().to_string();
        let relative = safe_name(&name)?;
        // The file type bits: absent, a regular file, or a folder.
        let mode = entry.unix_mode().unwrap_or(0);
        let folder = match mode & 0o170_000 {
            0 | 0o100_000 => entry.is_dir(),
            0o040_000 => true,
            _ => bail!("Archive entry {name:?} is a link or special file"),
        };
        let target = destination.join(relative);
        if folder {
            private_folder(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            private_folder(parent)?;
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode & 0o700 | 0o600);
        }
        let extracted = (|| copy(&mut entry, &mut options.open(&target)?, remaining, control))()
            .with_context(|| format!("Cannot extract {name:?}"))?;
        remaining -= extracted;
    }
    Ok(())
}

/// Create a folder and its parents for the current user only.
fn private_folder(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .with_context(|| format!("Cannot create {}", path.display()))
}

/// Check that an entry name can only refer to something inside the folder it
/// is extracted to, on any platform, and drop a folder's trailing slash.
fn safe_name(name: &str) -> Result<&str> {
    let path = name.strip_suffix('/').unwrap_or(name);
    let safe = !name.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
        && !path.split('/').next().unwrap_or(path).contains(':');
    ensure!(safe, "Archive entry {name:?} has an unsafe path");
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: Limits = Limits {
        entries: 10,
        bytes: 1000,
    };

    fn archive(dir: &Path, entries: &[(&str, &[u8], u32)]) -> std::path::PathBuf {
        let path = dir.join("test.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        for (name, content, mode) in entries {
            let options = SimpleFileOptions::default().unix_permissions(*mode);
            if *mode == 0o120_777 {
                zip.add_symlink(*name, "/etc/hosts", options).unwrap();
            } else {
                zip.start_file(*name, options).unwrap();
                zip.write_all(content).unwrap();
            }
        }
        zip.finish().unwrap();
        path
    }

    #[test]
    fn names_stay_inside_the_folder() {
        assert_eq!(safe_name("a/b.txt").unwrap(), "a/b.txt");
        assert_eq!(safe_name("a/b/").unwrap(), "a/b");
        assert_eq!(safe_name("a/x:y").unwrap(), "a/x:y");
        for bad in [
            "", "/", "/a", "../a", "a/../b", "./a", "a//b", "a\\b", "C:/a", "a\0",
        ] {
            assert!(safe_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn folders_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("source");
        fs::create_dir_all(root.join("sub/empty")).unwrap();
        fs::write(root.join(".hidden"), "h").unwrap();
        fs::write(root.join("sub/data"), vec![7; 500]).unwrap();
        fs::write(root.join("项目 run.sh"), "#!").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.join("项目 run.sh"), fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let path = dir.path().join("out.zip");
        let control = Control::default();
        pack(&root, File::create(&path).unwrap(), SMALL, &control).unwrap();
        let restored = dir.path().join("restored");
        extract(&path, &restored, SMALL, &control).unwrap();
        assert_eq!(fs::read(restored.join(".hidden")).unwrap(), b"h");
        assert_eq!(fs::read(restored.join("sub/data")).unwrap(), [7; 500]);
        assert!(restored.join("sub/empty").is_dir());
        #[cfg(unix)]
        for (name, expected) in [("项目 run.sh", 0o700), (".hidden", 0o600), ("sub", 0o700)] {
            assert_eq!(mode(&fs::metadata(restored.join(name)).unwrap()), expected);
        }
    }

    #[test]
    fn refuses_to_pack_what_could_not_be_restored() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("source");
        fs::create_dir(&root).unwrap();
        let try_pack =
            |limits| pack(&root, io::Cursor::new(vec![]), limits, &Control::default()).map(|_| ());
        fs::write(root.join("a"), [0; 600]).unwrap();
        fs::write(root.join("b"), [0; 600]).unwrap();
        let entries = Limits {
            entries: 1,
            ..LIMITS
        };
        assert!(try_pack(SMALL).is_err() && try_pack(entries).is_err());
        assert!(try_pack(LIMITS).is_ok());
        let cancelled = Control::default();
        cancelled.cancel();
        let error = pack(&root, io::Cursor::new(vec![]), LIMITS, &cancelled).unwrap_err();
        assert!(error.is::<Cancelled>());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", root.join("link")).unwrap();
            assert!(format!("{:#}", try_pack(LIMITS).unwrap_err()).contains("symlinks"));
            fs::remove_file(root.join("link")).unwrap();
            fs::write(root.join("back\\slash"), "").unwrap();
            assert!(try_pack(LIMITS).is_err());
        }
    }

    #[test]
    fn refuses_unsafe_archives() {
        for (entries, reason) in [
            (
                &[("ok", &b"ok"[..], 0o644), ("../up", b"x", 0o644)][..],
                "unsafe path",
            ),
            (&[("link", b"", 0o120_777)], "link or special file"),
            (&[("big", &[0; 1001], 0o644)], "size limit"),
            (
                &[("a", &[0; 600], 0o644), ("b", &[0; 600], 0o644)],
                "size limit",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = archive(dir.path(), entries);
            let inside = dir.path().join("inside/target");
            let error = extract(&path, &inside, SMALL, &Control::default()).unwrap_err();
            assert!(format!("{error:#}").contains(reason), "{error:#}");
            assert!(!dir.path().join("inside/up").exists());
        }
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<String> = (0..11).map(|n| n.to_string()).collect();
        let entries: Vec<(&str, &[u8], u32)> = names
            .iter()
            .map(|name| (&**name, &b""[..], 0o644))
            .collect();
        let path = archive(dir.path(), &entries);
        assert!(extract(&path, &dir.path().join("x"), SMALL, &Control::default()).is_err());
    }
}
