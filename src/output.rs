use anyhow::{Context, Result, bail};
use std::{
    fs::File,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub struct Output {
    path: PathBuf,
    temporary: NamedTempFile,
    overwrite: bool,
    automatic: bool,
}

impl Output {
    pub fn prepare(path: Option<&Path>, overwrite: bool) -> Result<Self> {
        let automatic = path.is_none();
        let path = match path {
            Some(path) => expand_path(path)?,
            None => {
                let recordings = crate::paths::recordings_dir()
                    .context("Cannot determine the recordings directory; specify --output")?;
                std::fs::create_dir_all(&recordings)
                    .with_context(|| format!("Cannot create {}", recordings.display()))?;
                recordings.join(format!(
                    "sensei-{}.wav",
                    chrono::Local::now().format("%Y-%m-%d-%H%M%S")
                ))
            }
        };
        Self::prepare_at(path, overwrite, automatic)
    }

    fn prepare_at(mut path: PathBuf, overwrite: bool, automatic: bool) -> Result<Self> {
        if !path.is_absolute() {
            path = std::env::current_dir()?.join(path);
        }
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
        {
            bail!("Output must have a .wav extension");
        }
        if automatic {
            path = available_name(&path);
        } else if path.exists() && !overwrite {
            bail!(
                "Output already exists: {}. Choose another path or use --overwrite",
                path.display()
            );
        }
        if path.is_dir() {
            bail!("Output is a directory: {}", path.display());
        }
        let parent = path.parent().context("Output has no parent directory")?;
        let temporary = tempfile::Builder::new()
            .prefix(".sensei-")
            .suffix(".wav.part")
            .tempfile_in(parent)
            .with_context(|| {
                format!(
                    "Cannot write to {} (parent directory must exist)",
                    parent.display()
                )
            })?;
        Ok(Self {
            path,
            temporary,
            overwrite,
            automatic,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn file(&self) -> Result<File> {
        self.temporary
            .reopen()
            .context("Cannot open temporary recording")
    }

    pub fn save(mut self) -> Result<PathBuf> {
        self.temporary
            .as_file()
            .sync_all()
            .context("Cannot sync recording to disk")?;
        loop {
            let result = if self.overwrite && !self.automatic {
                self.temporary.persist(&self.path)
            } else {
                self.temporary.persist_noclobber(&self.path)
            };
            match result {
                Ok(_) => return Ok(self.path),
                Err(error) => {
                    self.temporary = error.file;
                    if self.automatic && error.error.kind() == std::io::ErrorKind::AlreadyExists {
                        self.path = available_name(&self.path);
                        continue;
                    }
                    let reason = error.error;
                    // Preserve completed audio even if another process occupied the destination.
                    let (_file, recovered) = self
                        .temporary
                        .keep()
                        .context("Cannot preserve temporary recording")?;
                    bail!(
                        "Cannot save to {}: {reason}. Completed WAV preserved at {}",
                        self.path.display(),
                        recovered.display()
                    );
                }
            }
        }
    }
}

fn available_name(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().unwrap().to_string_lossy();
    for suffix in 1_u64.. {
        let candidate = path.with_file_name(format!("{stem}-{suffix}.wav"));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
}

fn expand_path(path: &Path) -> Result<PathBuf> {
    if let Ok(suffix) = path.strip_prefix("~") {
        return Ok(dirs::home_dir()
            .context("Cannot locate your home directory")?
            .join(suffix));
    }
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[cfg(unix)]
    #[test]
    fn automatic_destination_uses_default_or_configured_recordings_dir() {
        if let Some(home) = std::env::var_os("SENSEI_TEST_HOME") {
            let home = PathBuf::from(home);
            let config_dir = home.join(".config/sensei");
            let default = config_dir.join("recordings");
            assert_eq!(crate::paths::recordings_dir().unwrap(), default);
            assert!(!default.exists());
            let output = Output::prepare(None, false).unwrap();
            assert_eq!(output.path().parent(), Some(default.as_path()));
            assert!(default.is_dir());
            drop(output);

            let config = config_dir.join("config.toml");
            std::fs::write(&config, "recordings_dir = '~/Audio Recordings'\n").unwrap();
            let destination = home.join("Audio Recordings");
            assert_eq!(crate::paths::recordings_dir().unwrap(), destination);
            assert!(!destination.exists());
            let output = Output::prepare(None, false).unwrap();
            assert_eq!(output.path().parent(), Some(destination.as_path()));
            assert!(destination.is_dir());
            drop(output);
            assert_eq!(std::fs::read_dir(destination).unwrap().count(), 0);

            std::fs::write(&config, "recordings_dir = 123\n").unwrap();
            let error = Output::prepare(None, false).err().unwrap();
            assert!(format!("{error:#}").contains("Cannot parse"));
            assert!(Output::prepare(Some(&home.join("explicit.wav")), false).is_ok());
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "output::tests::automatic_destination_uses_default_or_configured_recordings_dir",
                "--nocapture",
            ])
            .env("HOME", home.path())
            .env("SENSEI_TEST_HOME", home.path())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn default_names_are_unique_and_always_inside_destination() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("sensei-2026-12-09-143052.wav");
        for _ in 0..3 {
            let output = Output::prepare_at(name.clone(), false, true).unwrap();
            output.save().unwrap();
        }
        assert!(name.exists());
        assert!(dir.path().join("sensei-2026-12-09-143052-1.wav").exists());
        assert!(dir.path().join("sensei-2026-12-09-143052-2.wav").exists());
    }

    #[test]
    fn existing_output_survives_refusal_and_failed_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.wav");
        std::fs::write(&path, b"original").unwrap();
        assert!(Output::prepare(Some(&path), false).is_err());
        let output = Output::prepare(Some(&path), true).unwrap();
        output.file().unwrap().write_all(b"replacement").unwrap();
        drop(output);
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        let output = Output::prepare(Some(&path), true).unwrap();
        output.file().unwrap().write_all(b"replacement").unwrap();
        output.save().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
    }

    #[test]
    fn concurrent_writer_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.wav");
        let output = Output::prepare(Some(&path), false).unwrap();
        std::fs::write(&path, b"other process").unwrap();
        assert!(output.save().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"other process");
    }

    #[test]
    fn rejects_wrong_extensions_and_missing_parents() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Output::prepare(Some(&dir.path().join("file.mp3")), false).is_err());
        assert!(Output::prepare(Some(&dir.path().join("missing/file.wav")), false).is_err());
    }
}
