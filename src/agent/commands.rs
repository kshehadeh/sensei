//! The `sensei agent` commands.

use super::{
    Agent, load,
    presets::{PRESETS, Preset, Search},
    save, setup_hint,
};
use crate::{
    cli::{Reported, agent::AgentCommand},
    console::{Console, print_table},
};
use anyhow::{Result, ensure};

pub fn run(command: AgentCommand) -> Result<()> {
    match command {
        AgentCommand::List => list(),
        AgentCommand::Set { agent } => set(agent),
        AgentCommand::Show => show(),
        AgentCommand::Clear => {
            save(None)?;
            println!("No coding agent is set.");
            Ok(())
        }
    }
}

fn list() -> Result<()> {
    let chosen = match load()? {
        Some(Agent::Named(name)) => Some(name),
        _ => None,
    };
    let search = Search::system();
    let mut rows = vec![["", "NAME", "AGENT", "STATUS"].map(String::from).to_vec()];
    for preset in PRESETS {
        let mark = if chosen.as_deref() == Some(preset.name) {
            "*"
        } else {
            ""
        };
        let status = match preset.resolve(&search) {
            Ok(launch) => format!("installed: {}", launch.command_line()),
            Err(_) if !preset.is_installed(&search) => format!("install: {}", preset.install),
            Err(error) => error.to_string(),
        };
        rows.push(vec![
            mark.into(),
            preset.name.into(),
            preset.display.into(),
            status,
        ]);
    }
    print_table(&rows)?;
    println!("\nChoose one with `sensei agent set NAME`.");
    Ok(())
}

fn set(words: Vec<String>) -> Result<()> {
    let agent = if words.is_empty() {
        Agent::Named(choose()?.name.into())
    } else {
        ensure!(!words[0].trim().is_empty(), "The agent name is empty");
        Agent::from_command(words)
    };
    save(Some(&agent))?;
    println!("Coding agent set to {}.", agent.name());
    describe(&agent);
    Ok(())
}

/// Say how the agent is started, or what is missing.
fn describe(agent: &Agent) {
    match agent.resolve() {
        Ok(launch) => println!("Runs: {}", launch.command_line()),
        Err(error) => println!("Not ready: {error:#}"),
    }
}

fn choose() -> Result<&'static Preset> {
    let search = Search::system();
    let installed: Vec<&Preset> = PRESETS
        .iter()
        .filter(|preset| preset.resolve(&search).is_ok())
        .collect();
    if installed.is_empty() {
        eprintln!("None of the agents Sensei knows is installed. Install one, then try again:");
        for preset in PRESETS {
            eprintln!("  {:<9} {}", preset.name, preset.install);
        }
        return Err(Reported.into());
    }
    let mut console = Console::new();
    let names: Vec<&str> = installed.iter().map(|preset| preset.name).collect();
    ensure!(
        console.is_interactive(),
        "Choose an agent with `sensei agent set NAME` (installed: {})",
        names.join(", ")
    );
    let options: Vec<String> = installed
        .iter()
        .map(|preset| format!("{}  ({})", preset.display, preset.name))
        .collect();
    Ok(installed[console.choose("Choose a coding agent", &options)?])
}

fn show() -> Result<()> {
    match load()? {
        Some(agent) => {
            println!("{}", agent.name());
            describe(&agent);
        }
        None => println!("No coding agent is set. {}", setup_hint()),
    }
    Ok(())
}
