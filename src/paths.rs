use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const CONFIG_DIR: &str = ".config/sensei";

#[derive(Deserialize)]
struct Config {
    recordings_dir: Option<PathBuf>,
}

fn home_dir() -> Result<PathBuf> {
    dirs::home_dir().context("Cannot locate your home directory")
}

/// Sensei's configuration directory: `~/.config/sensei`, on every platform.
pub fn sensei_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join(CONFIG_DIR))
}

/// The settings file, `config.toml` in [`sensei_dir`], unless `SENSEI_CONFIG`
/// is set.
pub fn config_path() -> Result<PathBuf> {
    match std::env::var_os("SENSEI_CONFIG").filter(|path| !path.is_empty()) {
        Some(path) => Ok(path.into()),
        None => Ok(sensei_dir()?.join("config.toml")),
    }
}

/// Folder used for discovery and new recordings. Defaults to `~/.config/sensei/recordings`.
pub fn recordings_dir() -> Result<PathBuf> {
    let home = home_dir()?;
    let config_dir = home.join(CONFIG_DIR);
    let default = config_dir.join("recordings");
    let config_path = config_path()?;
    let Some(path) = read_config::<Config>(&config_path)?.and_then(|config| config.recordings_dir)
    else {
        return Ok(default);
    };
    ensure!(
        !path.as_os_str().is_empty(),
        "recordings_dir in {} must not be empty",
        config_path.display()
    );
    Ok(home.join(path.strip_prefix("~").unwrap_or(&path)))
}

pub(crate) fn read_config<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read_to_string(path) {
        Ok(contents) => toml::from_str(&contents)
            .map(Some)
            .with_context(|| format!("Cannot parse {}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Cannot read {}", path.display())),
    }
}
