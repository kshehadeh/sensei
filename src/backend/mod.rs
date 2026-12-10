#[cfg(not(target_os = "macos"))]
use crate::{audio::Packet, cli::Source};
#[cfg(not(target_os = "macos"))]
use anyhow::Result;
#[cfg(not(target_os = "macos"))]
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{Capture, clock, devices, move_to_trash};

pub type Failure = Arc<Mutex<Option<String>>>;

#[derive(Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

pub fn fail(failure: &Failure, message: impl Into<String>) {
    let mut slot = failure.lock().unwrap_or_else(|poison| poison.into_inner());
    if slot.is_none() {
        *slot = Some(message.into());
    }
}

#[cfg(not(target_os = "macos"))]
pub fn devices() -> Result<Vec<Device>> {
    anyhow::bail!(
        "Audio capture currently requires macOS 15+. Windows and Linux backends are not implemented yet"
    )
}

#[cfg(not(target_os = "macos"))]
pub fn move_to_trash(_: &std::path::Path) -> Result<()> {
    anyhow::bail!("Moving recordings to the Trash is only supported on macOS")
}

#[cfg(not(target_os = "macos"))]
pub fn clock() -> f64 {
    0.0
}

#[cfg(not(target_os = "macos"))]
pub struct Capture;

#[cfg(not(target_os = "macos"))]
impl Capture {
    pub fn input_name(&self) -> Option<&str> {
        None
    }
    pub fn start(_: Source, _: Option<&str>, _: SyncSender<Packet>, _: Failure) -> Result<Self> {
        anyhow::bail!(
            "Audio capture currently requires macOS 15+. Windows and Linux backends are not implemented yet"
        )
    }
    pub fn stop(&mut self) -> Result<()> {
        Ok(())
    }
    pub fn check_device(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
