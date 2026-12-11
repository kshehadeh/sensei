//! The `sensei secrets` commands.

use super::{
    Control,
    config::{self, Config, Connection},
    console::{Console, printable},
    definition, describe, discover, host, labels, open,
    provider::{self, Check, Item, PROVIDERS, Preset, Provider, SetupUi},
    source, tags, type_label,
};
use crate::cli::{
    Reported,
    secrets::{ConnectArgs, ConnectionCommand, SecretsArgs, SecretsCommand},
};
use anyhow::{Context, Result};
use chrono::{Local, SecondsFormat};
use serde::Serialize;
use std::{
    io::{self, Write},
    sync::Once,
};
use unicode_width::UnicodeWidthStr;

pub fn run(args: SecretsArgs) -> Result<()> {
    let connection = args.connection.as_deref();
    match args.command {
        SecretsCommand::Setup {
            connect,
            from_store,
        } => setup(connect, from_store),
        SecretsCommand::Status => status(connection),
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

/// Open a connection for a command.
fn connect(connection: &Connection) -> Result<Box<dyn Provider>> {
    open(connection, patient(definition(connection)?.display_name))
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
    let configured = || -> Result<(String, Box<dyn Provider>)> {
        let path = config::path()?;
        let config = Config::load(&path)?;
        let (id, connection) = config.select(connection)?;
        definition(connection)?;
        let mut detail = format!("{} ({})", describe(connection), path.display());
        if config.connections.len() > 1 {
            detail = format!("connection {id:?}: {detail}");
        }
        Ok((detail, connect(connection)?))
    };
    let (detail, provider) = match configured() {
        Ok(configured) => configured,
        Err(error) => {
            let import = matches!(store_config(), Ok(Some(_))).then(|| {
                "import your store settings with `sensei secrets setup --from-store`".into()
            });
            return report(Check::failed(CONFIGURATION, format!("{error:#}"), import));
        }
    };
    report(Check::ok(CONFIGURATION, detail));
    let mut ok = true;
    provider.status(&mut |check| {
        ok &= check.ok;
        report(check);
    });
    if ok {
        report(match discover(provider.as_ref(), &[]) {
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
    let config = Config::load(&config::path()?)?;
    let provider = connect(config.select(connection)?.1)?;
    let items = discover(provider.as_ref(), &filters)?;
    if json {
        let entries: Vec<_> = items.iter().map(entry).collect();
        return print(&(serde_json::to_string_pretty(&entries)? + "\n"));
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
    print(&text)
}

/// Write to stdout, accepting a reader such as `head` that stops early.
fn print(text: &str) -> Result<()> {
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error.into()),
        _ => Ok(()),
    }
}
