//! The `sensei notes` commands.

use super::{
    config::{Config, Connection, validate_id},
    definition, describe, local_time, open,
    provider::{self, Check, Note, PROVIDERS, Preset, Provider, Summary},
    sort,
};
use crate::{
    cli::{
        Reported,
        notes::{ConnectArgs, ConnectionCommand, NotesArgs, NotesCommand},
    },
    console::{Console, print, print_table},
    process::Control,
    tui::widgets::printable,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use clap::CommandFactory;
use serde::Serialize;
use std::{
    io::{self, IsTerminal, Read},
    sync::Once,
};
use zeroize::Zeroizing;

pub fn run(args: NotesArgs) -> Result<()> {
    let Some(command) = args.command else {
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            return crate::tui::run_notes(args.connection);
        }
        let mut cli = crate::cli::Cli::command();
        cli.build();
        let notes = cli
            .find_subcommand_mut("notes")
            .context("Cannot find the notes commands")?;
        return Ok(notes.print_help()?);
    };
    let connection = args.connection.as_deref();
    match command {
        NotesCommand::Setup { connect } => setup(connect),
        NotesCommand::Status => status(connection),
        NotesCommand::List { json } => list(connection, json),
        NotesCommand::Show { name, id } => show(connection, name.as_deref(), id.as_deref()),
        NotesCommand::Create { name } => create(connection, &name),
        NotesCommand::Edit { name, id, title } => {
            edit(connection, name.as_deref(), id.as_deref(), title.as_deref())
        }
        NotesCommand::Delete { name, id } => delete(connection, name.as_deref(), id),
        NotesCommand::Open { name, id } => open_note(connection, name.as_deref(), id.as_deref()),
        NotesCommand::Connection { command } => match command {
            ConnectionCommand::Add(args) => add_connection(&mut Console::new(), args),
            ConnectionCommand::List => list_connections(),
            ConnectionCommand::Default { id } => {
                update_config(|config| config.set_default(&id))?;
                println!("Default connection is now {id:?}.");
                Ok(())
            }
            ConnectionCommand::Remove { id } => remove_connection(&id),
        },
    }
}

/// Explain a wait that has gone on long enough to cancel.
fn patient(provider: &'static str) -> Control {
    let told = Once::new();
    Control::on_slow(move || {
        told.call_once(|| {
            eprintln!("Still waiting for {provider}. Press Ctrl+C to cancel.");
        });
    })
}

struct Session {
    notes: Box<dyn Provider>,
    location: String,
    deletion: &'static str,
}

impl Session {
    fn open(id: Option<&str>) -> Result<Self> {
        let (id, connection, several) = {
            let config = Config::open()?;
            let (id, connection) = config.select(id)?;
            (
                id.to_string(),
                connection.clone(),
                config.connections.len() > 1,
            )
        };
        let connection = super::adopt_keychain_token(&id, connection)?;
        let mut location = describe(&connection);
        if several {
            location = format!("{id}: {location}");
        }
        let definition = definition(&connection)?;
        let control = patient(definition.display_name);
        Ok(Self {
            notes: open(&connection, control)?,
            location: printable(&location),
            deletion: definition.deletion,
        })
    }
}

/// A Notion connection whose token is saved but whose database is not.
fn unfinished(config: &Config) -> Option<String> {
    let connection = config.connections.get(&config.default)?;
    if connection.provider == "notion" && !database_ready(connection) {
        Some(config.default.clone())
    } else {
        None
    }
}

fn database_ready(connection: &Connection) -> bool {
    connection
        .settings
        .get("database_id")
        .is_some_and(|id| !id.is_empty())
}

fn update_config(change: impl FnOnce(&mut Config) -> Result<()>) -> Result<Config> {
    let mut config = Config::open()?;
    change(&mut config)?;
    config.save()?;
    Ok(config)
}

fn setup(args: ConnectArgs) -> Result<()> {
    add_connection(&mut Console::new(), args)
}

fn add_connection(console: &mut Console, args: ConnectArgs) -> Result<()> {
    let definition = match &args.provider {
        Some(name) => provider::lookup(name).with_context(|| {
            format!(
                "Unknown provider {name:?}; available: {}",
                provider::names()
            )
        })?,
        None if PROVIDERS.len() == 1 => &PROVIDERS[0],
        None => {
            let names: Vec<String> = PROVIDERS
                .iter()
                .map(|definition| definition.display_name.into())
                .collect();
            &PROVIDERS[console.choose("Select a note taker", &names)?]
        }
    };
    let (id, replacing, saved_token, existing) = {
        let config = Config::open()?;
        let id = args.id.clone().unwrap_or_else(|| {
            unfinished(&config).unwrap_or_else(|| config.suggest_id(definition.name))
        });
        // Check the id before setup creates anything in the note-taking app.
        validate_id(&id)?;
        let saved = config.connections.get(&id);
        let saved_token = saved
            .and_then(|connection| connection.settings.get("token"))
            .filter(|token| !token.is_empty())
            .cloned();
        // A finished connection keeps its notes. Setup only replaces its token.
        let existing = saved
            .filter(|connection| database_ready(connection))
            .map(|connection| {
                let mut settings = connection.settings.clone();
                settings.remove("token");
                settings
            });
        if existing.is_some() {
            ensure!(
                args.parent.is_none(),
                "Connection {id:?} already has its database; leave out --parent to replace its token, or choose another id with --as"
            );
        }
        (id, saved.is_some(), saved_token, existing)
    };
    let preset = Preset {
        parent: args.parent,
        connection_id: id.clone(),
        token: saved_token.map(Zeroizing::new),
        existing,
    };
    let connection = Connection {
        provider: definition.name.into(),
        settings: (definition.setup)(console, &preset, patient(definition.display_name))?,
    };
    let location = describe(&connection);
    let config = update_config(|config| {
        if config.connections.contains_key(&id) {
            config.replace(&id, connection)
        } else {
            config.add(&id, connection)
        }
    })?;
    // The catalog now holds the token. Drop a copy an older Sensei left in the keychain.
    // A failed save leaves that copy alone, because it may be the only one.
    (definition.forget)(&id);
    if replacing {
        println!("Updated connection {id:?} for {}.", printable(&location));
    } else {
        println!("Saved connection {id:?} for {}.", printable(&location));
    }
    if config.default != id {
        println!(
            "The default connection is {:?}; change it with `sensei notes connection default {id}`.",
            config.default
        );
    }
    println!("Run `sensei notes status` to check access.");
    Ok(())
}

fn list_connections() -> Result<()> {
    let config = Config::open()?;
    ensure!(
        !config.connections.is_empty(),
        "Notes are not set up. Run `sensei notes setup`"
    );
    let mut rows = vec![
        vec!["", "ID", "WHERE"]
            .into_iter()
            .map(String::from)
            .collect(),
    ];
    for (id, connection) in &config.connections {
        rows.push(vec![
            if id == &config.default { "*" } else { "" }.into(),
            id.clone(),
            describe(connection),
        ]);
    }
    print_table(&rows)
}

fn remove_connection(id: &str) -> Result<()> {
    let existing = Config::open()?.connections.get(id).cloned();
    update_config(|config| config.remove(id))?;
    if let Some(connection) = existing
        .as_ref()
        .and_then(|connection| definition(connection).ok())
    {
        (connection.forget)(id);
    }
    println!("Forgot connection {id:?}. The notes were not changed.");
    Ok(())
}

fn status(connection: Option<&str>) -> Result<()> {
    let mut ready = true;
    let opened = Session::open(connection);
    let session = match opened {
        Ok(session) => session,
        Err(error) => {
            println!("FAIL Configuration: {}", printable(&format!("{error:#}")));
            println!("\nNotes are not ready.");
            return Err(Reported.into());
        }
    };
    println!("ok   Configuration: {}", printable(&session.location));
    session.notes.status(&mut |check| {
        ready &= check.ok;
        print_check(&check);
    });
    if ready {
        println!("\nNotes are ready.");
        Ok(())
    } else {
        println!("\nNotes are not ready.");
        Err(Reported.into())
    }
}

fn print_check(check: &Check) {
    let mark = if check.ok { "ok  " } else { "FAIL" };
    println!("{mark} {}: {}", check.name, printable(&check.detail));
    if let Some(fix) = &check.fix {
        println!("     Fix: {fix}");
    }
}

fn notes(session: &Session) -> Result<Vec<Summary>> {
    let mut notes = session.notes.list()?;
    sort(&mut notes);
    Ok(notes)
}

fn find(notes: &[Summary], name: Option<&str>, id: Option<&str>) -> Result<Summary> {
    if let Some(id) = id {
        return notes
            .iter()
            .find(|note| note.id == id)
            .cloned()
            .with_context(|| format!("No managed note has ID {id:?}"));
    }
    let name = name.context("Name a note, or pass --id")?;
    let matches: Vec<&Summary> = notes.iter().filter(|note| note.title == name).collect();
    match matches.as_slice() {
        [] => bail!("No managed note is named {name:?}"),
        [note] => Ok((*note).clone()),
        _ => bail!("More than one note is named {name:?}; pass --id"),
    }
}

fn list(connection: Option<&str>, json: bool) -> Result<()> {
    let session = Session::open(connection)?;
    let notes = notes(&session)?;
    if json {
        let entries: Vec<_> = notes.iter().map(entry).collect();
        return print((serde_json::to_string_pretty(&entries)? + "\n").as_bytes());
    }
    if notes.is_empty() {
        eprintln!("No notes in {}.", session.location);
        return Ok(());
    }
    let mut rows = vec![["TITLE", "UPDATED", "ID"].map(String::from).to_vec()];
    rows.extend(notes.iter().map(|note| {
        vec![
            note.title.clone(),
            local_time(note.updated),
            note.id.clone(),
        ]
    }));
    print_table(&rows)
}

#[derive(Serialize)]
struct Entry<'a> {
    id: &'a str,
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    created: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated: Option<String>,
}

fn entry(note: &Summary) -> Entry<'_> {
    let stamp = |date: Option<DateTime<Utc>>| {
        date.map(|date| date.to_rfc3339_opts(SecondsFormat::AutoSi, true))
    };
    Entry {
        id: &note.id,
        title: &note.title,
        created: stamp(note.created),
        updated: stamp(note.updated),
    }
}

fn show(connection: Option<&str>, name: Option<&str>, id: Option<&str>) -> Result<()> {
    let session = Session::open(connection)?;
    let note = find(&notes(&session)?, name, id)?;
    let note = read(&session, &note)?;
    print(note.markdown.as_bytes())
}

fn open_note(connection: Option<&str>, name: Option<&str>, id: Option<&str>) -> Result<()> {
    let session = Session::open(connection)?;
    let note = find(&notes(&session)?, name, id)?;
    session.notes.show(&note.id)?;
    println!("Opened {:?} in the browser.", note.title);
    Ok(())
}

fn create(connection: Option<&str>, name: &str) -> Result<()> {
    let markdown = read_markdown()?;
    let session = Session::open(connection)?;
    let note = session.notes.create(name, &markdown)?;
    println!("Created {:?} ({}).", note.title, note.id);
    Ok(())
}

fn edit(
    connection: Option<&str>,
    name: Option<&str>,
    id: Option<&str>,
    title: Option<&str>,
) -> Result<()> {
    let markdown = read_markdown()?;
    let session = Session::open(connection)?;
    let note = find(&notes(&session)?, name, id)?;
    let title = title.unwrap_or(&note.title);
    session
        .notes
        .update(&note.id, note.updated, title, &markdown)?;
    println!("Updated {title:?}.");
    Ok(())
}

fn delete(connection: Option<&str>, name: Option<&str>, id: Option<String>) -> Result<()> {
    let mut console = Console::new();
    ensure!(
        console.is_interactive(),
        "Deleting needs confirmation in a terminal"
    );
    let session = Session::open(connection)?;
    let note = find(&notes(&session)?, name, id.as_deref())?;
    let question = format!(
        "Delete {:?} ({}) from {}? {} Type yes to confirm",
        note.title, note.id, session.location, session.deletion
    );
    if !console.ask(&question, "no")?.eq_ignore_ascii_case("yes") {
        eprintln!("Nothing was deleted.");
        return Ok(());
    }
    session.notes.delete(&note.id)?;
    println!("Deleted {:?}.", note.title);
    Ok(())
}

fn read(session: &Session, note: &Summary) -> Result<Note> {
    session.notes.read(&note.id)
}

/// Markdown from a pipe. A terminal is sent to the workspace instead, because
/// a line prompt cannot edit a note.
fn read_markdown() -> Result<String> {
    ensure!(
        !io::stdin().is_terminal(),
        "Pipe the markdown on standard input, or create the note in the workspace with `sensei notes`"
    );
    let mut markdown = String::new();
    io::stdin()
        .read_to_string(&mut markdown)
        .context("Cannot read the note")?;
    Ok(markdown)
}
