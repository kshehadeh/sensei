//! Places retrieved content on disk without ever overwriting anything.

use anyhow::{Context, Result, anyhow, bail, ensure};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

/// Expand a leading `~` to the home folder.
fn expand_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), dirs::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_path_buf(),
    }
}

/// An absolute path without `.` or `..`, keeping symlinks as written.
pub fn absolute(path: &Path) -> Result<PathBuf> {
    let path = expand_home(path);
    let absolute =
        std::path::absolute(&path).with_context(|| format!("Invalid path {}", path.display()))?;
    let mut clean = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other),
        }
    }
    Ok(clean)
}

fn exists(path: &Path) -> anyhow::Error {
    anyhow!(
        "A file or folder already exists at {}; Sensei never overwrites local files",
        path.display()
    )
}

/// Choose the final path for restored content. Content is placed inside an
/// existing folder under its default name. The result must not exist yet, and
/// its parent folder must.
pub fn resolve(destination: &Path, default_name: &str) -> Result<PathBuf> {
    ensure!(
        !destination.as_os_str().is_empty(),
        "The destination path is empty"
    );
    let mut path = absolute(destination)?;
    if path.is_dir() {
        path.push(default_name);
    }
    match fs::symlink_metadata(&path) {
        Ok(_) => return Err(exists(&path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("Cannot use {}", path.display()));
        }
    }
    let parent = path.parent().context("Invalid destination path")?;
    ensure!(
        parent.is_dir(),
        "The folder {} does not exist",
        parent.display()
    );
    Ok(path)
}

/// A private folder beside the destination. Content is prepared there and
/// moved into place only once complete; dropping it removes whatever is left.
pub struct Stage {
    folder: tempfile::TempDir,
    destination: PathBuf,
}

impl Stage {
    pub fn new(destination: &Path) -> Result<Self> {
        let parent = destination.parent().context("Invalid destination path")?;
        Ok(Self {
            folder: private_temp(".sensei-staging-", parent)?,
            destination: destination.into(),
        })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// Move a staged file into place, unless something appeared there.
    pub fn publish_file(self, staged: &Path) -> Result<()> {
        match fs::hard_link(staged, &self.destination) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(exists(&self.destination))
            }
            // Some filesystems have no hard links.
            Err(_) => self.publish_folder(staged),
        }
    }

    /// Move a staged folder into place, unless something appeared there.
    pub fn publish_folder(self, staged: &Path) -> Result<()> {
        if fs::symlink_metadata(&self.destination).is_ok() {
            bail!(exists(&self.destination));
        }
        fs::rename(staged, &self.destination)
            .with_context(|| format!("Cannot save to {}", self.destination.display()))
    }
}

/// A temporary folder that only the current user can open.
pub fn private_temp(prefix: &str, parent: &Path) -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder
        .tempdir_in(parent)
        .with_context(|| format!("Cannot write to {}", parent.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_cleaned_without_following_links() {
        let current = std::env::current_dir().unwrap();
        for (path, expected) in [
            (".", current.clone()),
            ("a/./b/../c", current.join("a/c")),
            ("..", current.parent().unwrap().into()),
            ("~/x", dirs::home_dir().unwrap().join("x")),
            ("~x", current.join("~x")),
        ] {
            assert_eq!(absolute(Path::new(path)).unwrap(), expected, "{path}");
        }
    }

    #[test]
    fn destinations_never_replace_anything() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(resolve(root, "new").unwrap(), root.join("new"));
        assert_eq!(resolve(&root.join("x"), "new").unwrap(), root.join("x"));
        fs::write(root.join("file"), "mine").unwrap();
        for (path, name) in [(root.join("file"), "new"), (root.into(), "file")] {
            let error = resolve(&path, name).unwrap_err().to_string();
            assert!(error.contains("already exists"), "{error}");
        }
        assert!(resolve(&root.join("missing/x"), "new").is_err());
        assert!(resolve(Path::new(""), "new").is_err());
        #[cfg(unix)]
        {
            // A dangling link is still something that must not be replaced.
            std::os::unix::fs::symlink("/nonexistent", root.join("link")).unwrap();
            assert!(resolve(&root.join("link"), "new").is_err());
        }
    }

    #[test]
    fn staging_is_private_and_always_removed() {
        let dir = tempfile::tempdir().unwrap();
        let leftovers = || {
            fs::read_dir(dir.path())
                .unwrap()
                .filter(|entry| {
                    let name = entry.as_ref().unwrap().file_name();
                    name.to_string_lossy().starts_with(".sensei-")
                })
                .count()
        };
        let target = dir.path().join("out");
        let stage = Stage::new(&target).unwrap();
        let staged = stage.path("payload");
        fs::write(&staged, "new").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(stage.folder.path()).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o700);
        }
        assert_eq!(leftovers(), 1);
        stage.publish_file(&staged).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(leftovers(), 0);

        // Something else may take the name while content is prepared.
        for folder in [false, true] {
            let stage = Stage::new(&target).unwrap();
            let staged = stage.path("payload");
            fs::write(&staged, "newer").unwrap();
            let result = if folder {
                stage.publish_folder(&staged)
            } else {
                stage.publish_file(&staged)
            };
            assert!(result.is_err());
            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert_eq!(leftovers(), 0);
        }
    }
}
