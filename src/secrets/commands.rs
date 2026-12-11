//! The `sensei secrets` commands.

use super::{
    Control,
    config::{self, Config, Connection},
    console::Console,
    definition, describe, discover, host, human_size,
    keep::{self, Keep, Source, Target},
    labels, open,
    provider::{self, Check, Item, PROVIDERS, Preset, Provider, SetupUi},
    pull::{self, Content},
    restore, source, tags, type_label,
};
use crate::{
    cli::{
        Reported,
        secrets::{
            ConnectArgs, ConnectionCommand, KeepArgs, PullArgs, SecretsArgs, SecretsCommand,
        },
    },
    tui::widgets::printable,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{Local, SecondsFormat};
use clap::CommandFactory;
use serde::Serialize;
use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    sync::Once,
};
use unicode_width::UnicodeWidthStr;

pub fn run(args: SecretsArgs) -> Result<()> {
    let Some(command) = args.command else {
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            return crate::tui::run_secrets(args.connection);
        }
        // Scripts get help instead of a screen they cannot use.
        let mut cli = crate::cli::Cli::command();
        cli.build();
        let secrets = cli
            .find_subcommand_mut("secrets")
            .context("Cannot find the secrets commands")?;
        return Ok(secrets.print_help()?);
    };
    let connection = args.connection.as_deref();
    match command {
        SecretsCommand::Setup {
            connect,
            from_store,
        } => setup(connect, from_store),
        SecretsCommand::Status => status(connection),
        SecretsCommand::Keep(args) => keep(connection, args),
        SecretsCommand::Pull(args) => pull(connection, args),
        SecretsCommand::Delete { name, id } => delete(connection, name.as_deref(), id),
        SecretsCommand::List { tags, json } => list(connection, &tags, json),
        SecretsCommand::Connection { command } => match command {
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

/// Explain a wait, which is usually for an approval prompt that may have opened
/// behind other windows. One message is enough for a whole command.
fn patient(provider: &'static str) -> Control {
    let told = Once::new();
    Control::on_slow(move || {
        told.call_once(|| {
            eprintln!(
                "Waiting for {provider}. If it is asking for approval, its window may be behind others. Press Ctrl+C to cancel."
            );
        });
    })
}

/// A vault opened for one command.
struct Session {
    vault: Box<dyn Provider>,
    /// Describes the vault for messages.
    location: String,
    control: Control,
}

impl Session {
    fn open(id: Option<&str>) -> Result<Self> {
        let config = Config::load(&config::path()?)?;
        let (id, connection) = config.select(id)?;
        let mut location = describe(connection);
        if config.connections.len() > 1 {
            location = format!("{id}: {location}");
        }
        let control = patient(definition(connection)?.display_name);
        Ok(Self {
            vault: open(connection, control.clone())?,
            location: printable(&location),
            control,
        })
    }

    /// From here on, let Ctrl+C clean up instead of ending the process at once,
    /// so that no partly restored content is left on disk. Call this after all
    /// questions are answered; a second Ctrl+C ends the process regardless.
    fn clean_up_on_interrupt(&self) -> Result<()> {
        let control = self.control.clone();
        ctrlc::set_handler(move || {
            if control.is_cancelled() {
                std::process::exit(130);
            }
            control.cancel();
        })
        .context("Cannot install the interrupt handler")
    }
}

fn update_config(change: impl FnOnce(&mut Config) -> Result<()>) -> Result<Config> {
    let path = config::path()?;
    let mut config = Config::load(&path)?;
    change(&mut config)?;
    config.save(&path)?;
    Ok(config)
}

/// The configuration of the `store` command line tool, if it has connections.
fn store_config() -> Result<Option<Config>> {
    let store = Config::load(&config::store_path()?)?;
    Ok(Some(store).filter(|store| !store.connections.is_empty()))
}

fn setup(args: ConnectArgs, from_store: bool) -> Result<()> {
    if from_store {
        let store = store_config()?.with_context(|| {
            let path = config::store_path().unwrap_or_default();
            format!("store has no connections in {}", path.display())
        })?;
        return import(store);
    }
    let mut console = Console::new();
    let unused = Config::load(&config::path()?)?.connections.is_empty();
    if unused && args.is_empty() && console.is_interactive() {
        match store_config() {
            Ok(Some(store)) => {
                console.info("Found existing store connections:");
                for (id, connection) in &store.connections {
                    console.info(&format!("  {id}: {}", describe(connection)));
                }
                if console.confirm("Import them?")? {
                    return import(store);
                }
            }
            Ok(None) => {}
            Err(error) => console.info(&format!("Skipping store's settings: {error:#}")),
        }
    }
    add_connection(&mut console, args)
}

fn import(store: Config) -> Result<()> {
    let config = update_config(|config| config.import(store))?;
    println!("Imported from store:");
    print_table(&connection_rows(&config))?;
    println!("\nRun `sensei secrets status` to check access.");
    Ok(())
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
            &PROVIDERS[console.choose("Select a provider", &names)?]
        }
    };
    let preset = Preset {
        account: args.account,
        vault: args.vault,
    };
    let connection = Connection {
        provider: definition.name.into(),
        settings: (definition.setup)(console, &preset, patient(definition.display_name))?,
    };
    let location = describe(&connection);
    let mut id = String::new();
    let config = update_config(|config| {
        let vault = connection.settings.get("vault_name");
        id = args
            .id
            .unwrap_or_else(|| config.suggest_id(vault.map_or("", String::as_str)));
        config.add(&id, connection)
    })?;
    println!("Saved connection {id:?} for {}.", printable(&location));
    if config.default != id {
        println!(
            "The default connection is {:?}; change it with `sensei secrets connection default {id}`.",
            config.default
        );
    }
    println!("Run `sensei secrets status` to check access at any time.");
    Ok(())
}

fn connection_rows(config: &Config) -> Vec<Vec<String>> {
    let mut rows = vec![["ID", "DEFAULT", "LOCATION"].map(String::from).to_vec()];
    for (id, connection) in &config.connections {
        let default = if *id == config.default { "*" } else { "" };
        rows.push(vec![id.clone(), default.into(), describe(connection)]);
    }
    rows
}

fn list_connections() -> Result<()> {
    let config = Config::load(&config::path()?)?;
    anyhow::ensure!(!config.connections.is_empty(), config::NOT_CONFIGURED);
    print_table(&connection_rows(&config))
}

fn remove_connection(id: &str) -> Result<()> {
    let mut was_default = false;
    let config = update_config(|config| {
        was_default = config.default == id;
        config.remove(id)
    })?;
    println!("Removed connection {id:?}.");
    if config.connections.is_empty() {
        println!("No connections remain; add one with `sensei secrets setup`.");
    } else if was_default {
        println!("Default connection is now {:?}.", config.default);
    }
    Ok(())
}

fn status(connection: Option<&str>) -> Result<()> {
    let mut ready = true;
    check(connection, &mut |check| {
        let mark = if check.ok { "ok  " } else { "FAIL" };
        println!("{mark} {}: {}", check.name, printable(&check.detail));
        if let Some(fix) = check.fix {
            println!("     Fix: {fix}");
        }
        ready &= check.ok;
    });
    if ready {
        println!("\nSecrets are ready.");
        Ok(())
    } else {
        println!("\nSecrets are not ready.");
        Err(Reported.into())
    }
}

/// Report every check up to the first that makes later ones meaningless.
fn check(connection: Option<&str>, report: &mut dyn FnMut(Check)) {
    const CONFIGURATION: &str = "Configuration";
    let opened = Session::open(connection).and_then(|session| Ok((session, config::path()?)));
    let (session, path) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            let import = matches!(store_config(), Ok(Some(_))).then(|| {
                "import your store settings with `sensei secrets setup --from-store`".into()
            });
            return report(Check::failed(CONFIGURATION, format!("{error:#}"), import));
        }
    };
    let detail = format!("{} ({})", session.location, path.display());
    report(Check::ok(CONFIGURATION, detail));
    let mut ok = true;
    session.vault.status(&mut |check| {
        ok &= check.ok;
        report(check);
    });
    if ok {
        report(match discover(session.vault.as_ref(), &[]) {
            Ok(items) => Check::ok(
                "Items",
                format!("{} stored (tagged {}/)", items.len(), tags::ROOT),
            ),
            Err(error) => Check::failed("Items", format!("{error:#}"), None),
        });
    }
}

#[derive(Serialize)]
struct Entry<'a> {
    id: &'a str,
    name: &'a str,
    category: &'a str,
    #[serde(rename = "type")]
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    tags: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated: Option<String>,
}

fn entry(item: &Item) -> Entry<'_> {
    Entry {
        id: &item.id,
        name: &item.title,
        category: &item.category,
        kind: type_label(item),
        host: host(item),
        source: source(item),
        tags: item
            .tags
            .iter()
            .filter(|tag| tags::is_store(tag))
            .map(String::as_str)
            .collect(),
        updated: item
            .updated
            .map(|date| date.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
    }
}

fn list(connection: Option<&str>, filters: &[String], json: bool) -> Result<()> {
    let filters = tags::normalize_all(filters)?;
    let session = Session::open(connection)?;
    let items = discover(session.vault.as_ref(), &filters)?;
    if json {
        let entries: Vec<_> = items.iter().map(entry).collect();
        return print((serde_json::to_string_pretty(&entries)? + "\n").as_bytes());
    }
    if items.is_empty() {
        eprintln!("No stored items match.");
        return Ok(());
    }
    let or_dash = |text: String| if text.is_empty() { "-".into() } else { text };
    let mut rows = vec![
        ["NAME", "TYPE", "HOST", "SOURCE", "TAGS", "UPDATED", "ID"]
            .map(String::from)
            .to_vec(),
    ];
    rows.extend(items.iter().map(|item| {
        let updated = item.updated.map(|date| {
            date.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        });
        vec![
            item.title.clone(),
            type_label(item),
            or_dash(host(item).unwrap_or_default().into()),
            or_dash(source(item).unwrap_or_default()),
            or_dash(labels(item).join(", ")),
            or_dash(updated.unwrap_or_default()),
            item.id.clone(),
        ]
    }));
    print_table(&rows)
}

fn keep(connection: Option<&str>, args: KeepArgs) -> Result<()> {
    // Check the labels before asking for text or access.
    tags::normalize_labels(&args.tags)?;
    let session = Session::open(connection)?;
    let source = match args.path {
        Some(path) => Source::Path(path),
        None => {
            let question = format!("Text to store as {:?}", args.name);
            Source::Text(Console::new().read_text(&question)?)
        }
    };
    session.clean_up_on_interrupt()?;
    let request = Keep {
        name: args.name,
        source,
        tags: args.tags,
        description: args.description,
        target: Target::Named,
    };
    let kept = keep::keep(session.vault.as_ref(), request, &session.control)?;
    println!(
        "{} {:?} ({}, {}) in {}",
        if kept.created { "Created" } else { "Updated" },
        kept.name,
        kept.kind,
        human_size(kept.size),
        session.location
    );
    match kept.incomplete {
        Some(reason) => bail!("The item was saved, but not completely: {reason}"),
        None => Ok(()),
    }
}

/// Find the one item meant by a name and tags, asking if there are several.
/// With neither, offer every item, newest first.
fn select(
    session: &Session,
    console: &mut Console,
    name: Option<&str>,
    filters: &[String],
) -> Result<Item> {
    let recent = name.is_none() && filters.is_empty();
    ensure!(
        !recent || console.is_interactive(),
        "Specify a name, --tag, or --id when the terminal is not interactive"
    );
    let mut items = discover(session.vault.as_ref(), filters)?;
    items.retain(|item| name.is_none_or(|name| item.title == name));
    let query = name
        .map(|name| format!("name {name:?}"))
        .into_iter()
        .chain(
            filters
                .iter()
                .map(|tag| format!("tag {}", tags::short(tag))),
        )
        .collect::<Vec<_>>()
        .join(" and ");
    if items.is_empty() {
        ensure!(
            !recent,
            "No stored items are available; add one with `sensei secrets keep`"
        );
        bail!("No stored item matches {query}; run `sensei secrets list` to see what is available");
    }
    if items.len() == 1 && !recent {
        return Ok(items.swap_remove(0));
    }
    if recent {
        // Items are already sorted by name, which breaks ties.
        items.sort_by_key(|item| std::cmp::Reverse(item.updated));
    }
    let choices: Vec<String> = items.iter().map(choice).collect();
    ensure!(
        console.is_interactive(),
        "{} items match {query}; choose one with --id:\n  {}",
        items.len(),
        choices.join("\n  ")
    );
    let question = if recent {
        "Choose an item (most recently updated first)".into()
    } else {
        format!("{} items match {query}", items.len())
    };
    let index = console.choose(&question, &choices)?;
    Ok(items.swap_remove(index))
}

fn choice(item: &Item) -> String {
    let mut text = format!("{}  [{}]", item.title, type_label(item));
    if let Some(updated) = item.updated {
        let updated = updated.with_timezone(&Local).format("%Y-%m-%d %H:%M");
        text.push_str(&format!("  {updated}"));
    }
    if let Some(host) = host(item) {
        text.push_str(&format!("  from {host}"));
    }
    let labels = labels(item);
    if !labels.is_empty() {
        text.push_str(&format!("  {}", labels.join(", ")));
    }
    printable(&format!("{text}  ({})", item.id))
}

fn pull(connection: Option<&str>, args: PullArgs) -> Result<()> {
    let filters = tags::normalize_all(&args.tags)?;
    let session = Session::open(connection)?;
    let vault = session.vault.as_ref();
    let mut console = Console::new();
    let id = match args.id {
        Some(id) => id,
        None => select(&session, &mut console, args.name.as_deref(), &filters)?.id,
    };
    let detail = vault.get_item(&id)?;
    let item = &detail.item;
    ensure!(
        tags::discoverable(&item.tags),
        "Item {id} has no {}/ tag; add one to use it here",
        tags::ROOT
    );
    ensure!(
        args.name.as_ref().is_none_or(|name| *name == item.title)
            && tags::matches_all(&item.tags, &filters),
        "Item {id} does not match the given name and tags"
    );
    let content = pull::content(&detail, args.as_zip)?;
    ensure!(
        args.field.is_none() || content == Content::Field,
        "--field applies only to items with fields; {:?} is a {}",
        item.title,
        type_label(item)
    );
    if let Content::File(name) | Content::Folder(name) = &content {
        let what = match content {
            Content::Folder(_) => "folder",
            _ => "file",
        };
        let to = match args.to {
            Some(to) => to,
            None => {
                ensure!(
                    console.is_interactive(),
                    "--to PATH is needed to save a {what} when the terminal is not interactive"
                );
                let default = format!(".{}{name}", std::path::MAIN_SEPARATOR);
                PathBuf::from(console.ask(&format!("Save {what} to"), &default)?)
            }
        };
        let destination = restore::resolve(&to, name)?;
        session.clean_up_on_interrupt()?;
        pull::save(vault, &detail, &content, &destination, &session.control)?;
        eprintln!("Saved {:?} to {}", item.title, destination.display());
        return Ok(());
    }

    let field = match (&content, args.field) {
        (Content::Field, Some(wanted)) => Some(pull::find_field(&detail, &wanted)?),
        (Content::Field, None) => {
            let names = pull::field_names(&detail);
            ensure!(!names.is_empty(), "{:?} has no fields", item.title);
            ensure!(
                console.is_interactive(),
                "{:?} is a {}; choose a field with --field (available: {})",
                item.title,
                item.category,
                names.join(", ")
            );
            let question = format!("Choose a field of {:?}", item.title);
            Some(&detail.fields[console.choose(&question, &names)?])
        }
        _ => None,
    };
    let default_name = format!("{}.txt", super::safe_file_name(&item.title));
    let destination = match &args.to {
        Some(to) => Some(restore::resolve(to, &default_name)?),
        None => None,
    };
    session.clean_up_on_interrupt()?;
    let data = pull::read(vault, &detail, field)?;
    match destination {
        Some(destination) => {
            pull::save_text(&data, &destination)?;
            eprintln!("Saved {:?} to {}", item.title, destination.display());
            Ok(())
        }
        None => print(&data),
    }
}

fn delete(connection: Option<&str>, name: Option<&str>, id: Option<String>) -> Result<()> {
    let mut console = Console::new();
    ensure!(
        console.is_interactive(),
        "Deleting needs confirmation in a terminal"
    );
    let session = Session::open(connection)?;
    let id = match id {
        Some(id) => id,
        None => select(&session, &mut console, name, &[])?.id,
    };
    let item = session.vault.get_item(&id)?.item;
    // The vault may also accept a name here, which could mean another item.
    ensure!(item.id == id, "No stored item has ID {id:?}");
    ensure!(
        tags::discoverable(&item.tags),
        "Item {id} has no {}/ tag, so it cannot be deleted here",
        tags::ROOT
    );
    let question = format!(
        "Delete {:?} ({id}) from {}? Type yes to confirm",
        item.title, session.location
    );
    if !console.ask(&question, "no")?.eq_ignore_ascii_case("yes") {
        eprintln!("Nothing was deleted.");
        return Ok(());
    }
    session.vault.delete_item(&id)?;
    eprintln!("Deleted {:?}.", item.title);
    Ok(())
}

/// Print rows as aligned columns.
fn print_table(rows: &[Vec<String>]) -> Result<()> {
    let columns = rows.first().map_or(0, Vec::len);
    let rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.iter().map(|cell| printable(cell)).collect())
        .collect();
    let widths: Vec<usize> = (0..columns)
        .map(|column| {
            rows.iter()
                .map(|row| row[column].width())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut text = String::new();
    for row in &rows {
        for (column, cell) in row.iter().enumerate() {
            text.push_str(cell);
            if column + 1 < columns {
                text.push_str(&" ".repeat(widths[column] - cell.width() + 2));
            }
        }
        text.push('\n');
    }
    print(text.as_bytes())
}

/// Write to stdout, accepting a reader such as `head` that stops early.
fn print(data: &[u8]) -> Result<()> {
    let mut stdout = io::stdout().lock();
    match stdout.write_all(data).and_then(|()| stdout.flush()) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error.into()),
        _ => Ok(()),
    }
}
