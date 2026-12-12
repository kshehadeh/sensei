//! The coding agent that Sensei asks for suggestions. Any feature can use it.

mod acp;
mod commands;
pub(crate) mod presets;

pub use commands::run;

use crate::process::Control;
use acp::Launch;
use anyhow::{Context, Result, ensure};
use presets::{PRESETS, Search};
use std::{
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::Path,
};
use toml_edit::{Array, DocumentMut, Item, Table, value};

/// The chosen agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Agent {
    /// A known agent, found each time it is used.
    Named(String),
    /// The full command line of any agent that speaks the protocol.
    Command(Vec<String>),
}

impl Agent {
    /// Prefer a known agent's name over the command that starts it, so that
    /// upgrades and Node.js are handled.
    pub fn from_command(command: Vec<String>) -> Self {
        match command.as_slice() {
            [name] => match presets::lookup(name).or_else(|| presets::by_command(name)) {
                Some(preset) => Self::Named(preset.name.into()),
                None => Self::Command(command),
            },
            _ => Self::Command(command),
        }
    }

    /// The agent's name for messages.
    pub fn name(&self) -> String {
        match self {
            Self::Named(name) => {
                presets::lookup(name).map_or_else(|| name.clone(), |preset| preset.display.into())
            }
            Self::Command(command) => command.join(" "),
        }
    }

    /// Find how to start the agent, or explain what is missing.
    fn resolve(&self) -> Result<Launch> {
        let search = Search::system();
        match self {
            Self::Named(name) => presets::lookup(name)
                .with_context(|| {
                    format!("Unknown agent {name:?}; known agents: {}", presets::names())
                })?
                .resolve(&search),
            Self::Command(command) => {
                let program = command.first().context("The agent command is empty")?;
                ensure!(
                    search.program(OsStr::new(program)).is_some(),
                    "The agent command {program:?} was not found"
                );
                Ok(Launch {
                    name: self.name(),
                    program: program.into(),
                    args: command[1..].iter().map(Into::into).collect(),
                    env: &[],
                })
            }
        }
    }

    /// Check that the agent can be started, without starting it.
    pub fn check(&self) -> Result<()> {
        self.resolve().map(|_| ())
    }

    /// Ask one question and wait for the answer. The agent sees only `prompt`.
    pub fn ask(&self, prompt: &str, control: &Control) -> Result<String> {
        acp::ask(&self.resolve()?, prompt, control)
    }
}

/// How to choose an agent, naming the installed ones.
pub fn setup_hint() -> String {
    let search = Search::system();
    let installed: Vec<&str> = PRESETS
        .iter()
        .filter(|preset| preset.resolve(&search).is_ok())
        .map(|preset| preset.name)
        .collect();
    match installed.first() {
        Some(first) => format!(
            "Installed: {}. Run `sensei agent set {first}`, or `sensei agent set` to choose.",
            installed.join(", ")
        ),
        None => {
            "Run `sensei agent list` to see the agents Sensei knows and how to install one.".into()
        }
    }
}

/// The chosen agent, if any, from the settings file.
pub fn load() -> Result<Option<Agent>> {
    load_from(&crate::paths::config_path()?)
}

/// Choose an agent, or none, keeping the rest of the settings file as it is.
pub fn save(agent: Option<&Agent>) -> Result<()> {
    save_to(&crate::paths::config_path()?, agent)
}

fn read(path: &Path) -> Result<DocumentMut> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(error).with_context(|| format!("Cannot read {}", path.display()));
        }
    };
    text.parse()
        .with_context(|| format!("Cannot parse {}", path.display()))
}

fn load_from(path: &Path) -> Result<Option<Agent>> {
    let document = read(path)?;
    let Some(agent) = document.get("agent") else {
        return Ok(None);
    };
    let invalid = || {
        format!(
            "[agent] in {} must have a `name`, or a `command` list",
            path.display()
        )
    };
    if let Some(name) = agent.get("name") {
        let name = name.as_str().with_context(invalid)?;
        return Ok(Some(Agent::Named(name.into())));
    }
    let command = agent
        .get("command")
        .and_then(Item::as_array)
        .with_context(invalid)?
        .iter()
        .map(|word| word.as_str().map(String::from).with_context(invalid))
        .collect::<Result<Vec<_>>>()?;
    ensure!(!command.is_empty(), invalid());
    Ok(Some(Agent::Command(command)))
}

fn save_to(path: &Path, agent: Option<&Agent>) -> Result<()> {
    let mut document = read(path)?;
    match agent {
        None => {
            if document.remove("agent").is_none() {
                return Ok(());
            }
        }
        Some(agent) => {
            let table = document
                .entry("agent")
                .or_insert_with(|| Item::Table(Table::new()))
                .as_table_like_mut()
                .with_context(|| format!("[agent] in {} is not a table", path.display()))?;
            table.remove("name");
            table.remove("command");
            match agent {
                Agent::Named(name) => table.insert("name", value(name)),
                Agent::Command(command) => {
                    table.insert("command", value(command.iter().collect::<Array>()))
                }
            };
        }
    }
    let write = || -> Result<()> {
        // Settings are often a link into a folder of dotfiles; keep the link.
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.into());
        let folder = target.parent().context("Invalid settings path")?;
        fs::create_dir_all(folder)?;
        let mut file = tempfile::Builder::new()
            .prefix(".config-")
            .tempfile_in(folder)?;
        file.write_all(document.to_string().as_bytes())?;
        if let Ok(metadata) = fs::metadata(&target) {
            file.as_file().set_permissions(metadata.permissions())?;
        }
        file.persist(&target)?;
        Ok(())
    };
    write().with_context(|| format!("Cannot save {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_is_saved_without_disturbing_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sensei/config.toml");
        assert_eq!(load_from(&path).unwrap(), None);
        save_to(&path, None).unwrap();
        assert!(!path.exists());
        let command = Agent::Command(vec!["my agent".into(), "--acp".into()]);
        save_to(&path, Some(&command)).unwrap();
        assert_eq!(load_from(&path).unwrap(), Some(command));

        let settings = "# Mine\nrecordings_dir = '~/Audio'  # keep\n";
        fs::write(&path, settings).unwrap();
        let named = Agent::Named("claude".into());
        save_to(&path, Some(&named)).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert_eq!(saved, format!("{settings}\n[agent]\nname = \"claude\"\n"));
        assert_eq!(load_from(&path).unwrap(), Some(named));
        save_to(&path, None).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), settings);
    }

    #[test]
    fn invalid_settings_are_reported_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        for text in [
            "[agent]",
            "agent = 'x'",
            "[agent]\ncommand = []",
            "[agent]\nname = 1",
        ] {
            fs::write(&path, text).unwrap();
            assert!(load_from(&path).is_err(), "{text}");
        }
        fs::write(&path, "not toml").unwrap();
        assert!(save_to(&path, Some(&Agent::Named("claude".into()))).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "not toml");
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_a_linked_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles.toml");
        let link = dir.path().join("config.toml");
        fs::write(&real, "").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        save_to(&link, Some(&Agent::Named("codex".into()))).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains("codex"));
    }

    #[test]
    fn known_commands_become_names() {
        let agent =
            |words: &[&str]| Agent::from_command(words.iter().map(|w| (*w).into()).collect());
        assert_eq!(agent(&["claude-agent-acp"]), Agent::Named("claude".into()));
        assert_eq!(agent(&["Codex"]), Agent::Named("codex".into()));
        // This needs arguments to speak the protocol, so it is taken as a name.
        assert_eq!(agent(&["gemini"]), Agent::Named("gemini".into()));
        let custom = ["claude-agent-acp".to_string(), "--debug".into()];
        assert_eq!(
            Agent::from_command(custom.to_vec()),
            Agent::Command(custom.into())
        );
    }
}
