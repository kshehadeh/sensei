//! Coding agents that Sensei can find and start by name, from the registry at
//! <https://agentclientprotocol.com/get-started/agents>.

use super::acp::Launch;
use anyhow::{Result, bail};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

pub struct Preset {
    pub name: &'static str,
    pub display: &'static str,
    /// Commands that start it, in order of preference.
    commands: &'static [&'static [&'static str]],
    /// How to install it and sign in.
    pub install: &'static str,
    env: &'static [(&'static str, &'static str)],
}

const fn preset(
    name: &'static str,
    display: &'static str,
    commands: &'static [&'static [&'static str]],
    install: &'static str,
) -> Preset {
    Preset {
        name,
        display,
        commands,
        install,
        env: &[],
    }
}

pub const PRESETS: &[Preset] = &[
    preset(
        "claude",
        "Claude Code",
        &[&["claude-agent-acp"], &["claude-code-acp"]],
        "npm install -g @agentclientprotocol/claude-agent-acp, then sign in by running `claude` once",
    ),
    preset(
        "codex",
        "Codex",
        &[&["codex-acp"]],
        "npm install -g @agentclientprotocol/codex-acp, then sign in with `codex login`",
    ),
    preset(
        "gemini",
        "Gemini CLI",
        &[&["gemini", "--acp"]],
        "npm install -g @google/gemini-cli, then sign in by running `gemini` once",
    ),
    Preset {
        env: &[("DROID_DISABLE_AUTO_UPDATE", "true")],
        ..preset(
            "droid",
            "Factory Droid",
            &[&["droid", "exec", "--output-format", "acp-daemon"]],
            "see https://factory.ai/product/cli, then sign in by running `droid` once",
        )
    },
    preset(
        "copilot",
        "GitHub Copilot CLI",
        &[&["copilot", "--acp"]],
        "npm install -g @github/copilot, then sign in by running `copilot` once",
    ),
    preset(
        "cursor",
        "Cursor",
        &[&["cursor-agent", "acp"]],
        "see https://cursor.com/docs/cli/acp",
    ),
    preset(
        "opencode",
        "OpenCode",
        &[&["opencode", "acp"]],
        "npm install -g opencode-ai (see https://opencode.ai)",
    ),
    preset(
        "goose",
        "goose",
        &[&["goose", "acp"]],
        "see https://block.github.io/goose/",
    ),
    preset(
        "qwen",
        "Qwen Code",
        &[&["qwen", "--acp"]],
        "npm install -g @qwen-code/qwen-code",
    ),
    Preset {
        env: &[("AUGMENT_DISABLE_AUTO_UPDATE", "1")],
        ..preset(
            "auggie",
            "Auggie CLI",
            &[&["auggie", "--acp"]],
            "npm install -g @augmentcode/auggie",
        )
    },
    preset(
        "kimi",
        "Kimi Code",
        &[&["kimi", "acp"]],
        "npm install -g @moonshot-ai/kimi-code",
    ),
    preset(
        "vibe",
        "Mistral Vibe",
        &[&["vibe-acp"]],
        "see https://docs.mistral.ai/vibe/code/use-vibe-in-other-ides",
    ),
];

pub fn lookup(name: &str) -> Option<&'static Preset> {
    PRESETS
        .iter()
        .find(|preset| preset.name.eq_ignore_ascii_case(name.trim()))
}

/// A known agent that is started by `command` alone.
pub fn by_command(command: &str) -> Option<&'static Preset> {
    PRESETS
        .iter()
        .find(|preset| preset.commands.contains(&&[command][..]))
}

pub fn names() -> String {
    let names: Vec<&str> = PRESETS.iter().map(|preset| preset.name).collect();
    names.join(", ")
}

/// Where programs are looked for.
pub struct Search {
    path: OsString,
    home: Option<PathBuf>,
    /// Places Node.js is installed outside a version manager.
    nodes: Vec<PathBuf>,
}

impl Search {
    pub fn system() -> Self {
        Self {
            path: std::env::var_os("PATH").unwrap_or_default(),
            home: dirs::home_dir(),
            nodes: [
                "/opt/homebrew/bin/node",
                "/usr/local/bin/node",
                "/usr/bin/node",
            ]
            .map(PathBuf::from)
            .into(),
        }
    }

    /// Find a program by name on the PATH, or check one given by path.
    pub fn program(&self, name: &OsStr) -> Option<PathBuf> {
        let extensions: &[&str] = if cfg!(windows) {
            &["", ".exe", ".cmd", ".bat"]
        } else {
            &[""]
        };
        let find = |folder: &Path| {
            extensions.iter().find_map(|extension| {
                let mut file = name.to_os_string();
                file.push(extension);
                Some(folder.join(file)).filter(|path| is_program(path))
            })
        };
        if Path::new(name).components().count() > 1 {
            return find(Path::new(""));
        }
        std::env::split_paths(&self.path)
            .filter(|folder| !folder.as_os_str().is_empty())
            .find_map(|folder| find(&folder))
    }
}

impl Preset {
    /// Whether one of its commands exists, even if it cannot be started.
    pub fn is_installed(&self, search: &Search) -> bool {
        self.commands
            .iter()
            .any(|command| search.program(OsStr::new(command[0])).is_some())
    }

    /// Find an installed way to start the agent.
    pub fn resolve(&self, search: &Search) -> Result<Launch> {
        for command in self.commands {
            let Some(path) = search.program(OsStr::new(command[0])) else {
                continue;
            };
            let mut args: Vec<OsString> = command[1..].iter().map(OsString::from).collect();
            let mut program = path.clone().into_os_string();
            if needs_node(&path) && search.program(OsStr::new("node")).is_none() {
                // Common when Node.js comes from a version manager.
                let Some(node) = find_node(&path, search) else {
                    bail!(
                        "{} is installed at {}, but it needs Node.js and `node` is not on your PATH",
                        self.display,
                        path.display()
                    );
                };
                args.insert(0, program);
                program = node.into_os_string();
            }
            return Ok(Launch {
                name: self.display.into(),
                program,
                args,
                env: self.env,
            });
        }
        let commands: Vec<String> = self
            .commands
            .iter()
            .map(|command| format!("`{}`", command[0]))
            .collect();
        bail!(
            "{} is not installed ({} was not found). To install it: {}",
            self.display,
            commands.join(" or "),
            self.install
        )
    }
}

fn is_program(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

/// Whether a program is a script that starts with `#!/usr/bin/env node`.
fn needs_node(path: &Path) -> bool {
    let mut line = vec![];
    let read = File::open(path)
        .and_then(|file| BufReader::new(file.take(256)).read_until(b'\n', &mut line));
    let line = String::from_utf8_lossy(&line);
    let Some(command) = line.strip_prefix("#!").filter(|_| read.is_ok()) else {
        return false;
    };
    let mut words = command.split_whitespace();
    words.next().is_some_and(|word| word.ends_with("/env"))
        && words.find(|word| !word.starts_with('-')) == Some("node")
}

/// Look for Node.js beside a script and its package, then where it is usually
/// installed, preferring a version manager's newest version.
fn find_node(script: &Path, search: &Search) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = script
        .parent()
        .map(|folder| folder.join("node"))
        .into_iter()
        .collect();
    if let Ok(real) = fs::canonicalize(script) {
        // npm installs packages in <prefix>/lib/node_modules.
        let prefix = real
            .ancestors()
            .find(|path| path.ends_with("lib/node_modules"))
            .and_then(|path| path.ancestors().nth(2));
        candidates.extend(prefix.map(|prefix| prefix.join("bin/node")));
    }
    candidates.extend(search.nodes.iter().cloned());
    if let Some(home) = &search.home {
        candidates.push(home.join(".volta/bin/node"));
        for (versions, node) in [
            (".nvm/versions/node", "bin/node"),
            (".local/share/mise/installs/node", "bin/node"),
            (".local/share/fnm/node-versions", "installation/bin/node"),
            (
                "Library/Application Support/fnm/node-versions",
                "installation/bin/node",
            ),
            (".asdf/installs/nodejs", "bin/node"),
        ] {
            let mut installed: Vec<PathBuf> = fs::read_dir(home.join(versions))
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .collect();
            installed.sort_by_key(|path| std::cmp::Reverse(version(path)));
            candidates.extend(installed.into_iter().map(|path| path.join(node)));
        }
    }
    candidates.into_iter().find(|path| is_program(path))
}

/// The numbers in a version folder's name, such as `v22.10.0`.
fn version(path: &Path) -> Vec<u64> {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .split(|ch: char| !ch.is_ascii_digit())
        .filter_map(|number| number.parse().ok())
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn program(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn finds_installed_agents_and_explains_missing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let search = Search {
            path: std::env::join_paths([dir.path().join("none"), bin.clone()]).unwrap(),
            home: Some(dir.path().join("home")),
            nodes: vec![],
        };
        let claude = lookup(" Claude ").unwrap();
        let missing = claude.resolve(&search).unwrap_err().to_string();
        assert!(
            missing.contains("`claude-agent-acp` or `claude-code-acp`"),
            "{missing}"
        );
        assert!(missing.contains("npm install"), "{missing}");
        // The second command is used when only it is installed.
        program(&bin.join("claude-code-acp"), "#!/bin/sh\n");
        let launch = claude.resolve(&search).unwrap();
        assert_eq!(launch.program, bin.join("claude-code-acp"));
        // A file that cannot run does not count.
        fs::write(bin.join("claude-agent-acp"), "").unwrap();
        assert_eq!(claude.resolve(&search).unwrap(), launch);
        program(&bin.join("gemini"), "#!/bin/sh\n");
        let gemini = lookup("gemini").unwrap().resolve(&search).unwrap();
        assert!(gemini.command_line().ends_with("gemini --acp"));
        assert!(lookup("unknown").is_none());
        assert!(search.program(bin.join("gemini").as_os_str()).is_some());
    }

    #[test]
    fn finds_node_for_scripts_when_it_is_not_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let home = dir.path().join("home");
        let search = Search {
            path: bin.clone().into(),
            home: Some(home.clone()),
            nodes: vec![],
        };
        program(&bin.join("codex-acp"), "#!/usr/bin/env -S node --flag\nx");
        let codex = lookup("codex").unwrap();
        let error = codex.resolve(&search).unwrap_err().to_string();
        assert!(error.contains("needs Node.js"), "{error}");
        for version in ["v9.1.0", "v22.2.0", "v22.10.0"] {
            program(
                &home
                    .join(".nvm/versions/node")
                    .join(version)
                    .join("bin/node"),
                "",
            );
        }
        let launch = codex.resolve(&search).unwrap();
        assert_eq!(
            launch.program,
            home.join(".nvm/versions/node/v22.10.0/bin/node")
        );
        assert_eq!(launch.args, [bin.join("codex-acp")]);
        program(&bin.join("node"), "");
        assert_eq!(
            codex.resolve(&search).unwrap().program,
            bin.join("codex-acp")
        );
    }
}
