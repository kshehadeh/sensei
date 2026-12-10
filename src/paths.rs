use anyhow::{Context, Result};
use std::path::PathBuf;

/// Sensei's configuration directory: `~/.config/sensei`, on every platform.
pub fn sensei_dir() -> Result<PathBuf> {
    Ok(dirs::home_dir()
        .context("Cannot locate your home directory")?
        .join(".config/sensei"))
}

/// Default destination for new recordings: `~/.config/sensei/recordings`.
pub fn recordings_dir() -> Result<PathBuf> {
    Ok(sensei_dir()?.join("recordings"))
}

/// Folders scanned for default-named recordings. Downloads stays in the list
/// so recordings made before the default moved remain discoverable.
pub fn discovery_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Ok(recordings) = recordings_dir() {
        dirs.push(recordings);
    }
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join("Downloads"));
    }
    dirs
}
