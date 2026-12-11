use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{fs, io, path::PathBuf};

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
    let contents = match fs::read_to_string(&config_path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(default),
        Err(error) => {
            return Err(error).with_context(|| format!("Cannot read {}", config_path.display()));
        }
    };
    let config: Config = toml::from_str(&contents)
        .with_context(|| format!("Cannot parse {}", config_path.display()))?;
    let Some(path) = config.recordings_dir else {
        return Ok(default);
    };
    ensure!(
        !path.as_os_str().is_empty(),
        "recordings_dir in {} must not be empty",
        config_path.display()
    );
    Ok(home.join(path.strip_prefix("~").unwrap_or(&path)))
}
