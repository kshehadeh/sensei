use clap::Parser;
use sensei::{
    catalog::Catalog,
    cli::{Cli, Command, KeyCommand, Reported},
    process::Cancelled,
};

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    configure_model_cache();
    let result = match cli.command {
        None | Some(Command::Tui) => sensei::tui::run(),
        Some(Command::Devices) => sensei::backend::devices().map(|devices| {
            println!("System playback: use --source system");
            println!("Microphones (use an ID with --input-device):");
            for device in devices {
                println!(
                    "{}\t{}{}",
                    device.id,
                    device.name,
                    if device.is_default { " (default)" } else { "" }
                );
            }
        }),
        Some(Command::Record(args)) => sensei::recorder::record(args),
        Some(Command::Secrets(args)) => sensei::secrets::run(args),
        Some(Command::Notes(args)) => sensei::notes::run(args),
        Some(Command::Memory { command }) => command.run(),
        Some(Command::Mcp) => sensei::mcp::run(),
        Some(Command::Agent { command }) => sensei::agent::run(command),
        Some(Command::Key { command }) => match command {
            KeyCommand::Export { file } => Catalog::export_key(&file)
                .map(|()| println!("Catalog key exported to {}", file.display())),
            KeyCommand::Import { file, replace } => Catalog::import_key(&file, replace)
                .map(|()| println!("Catalog key imported into the system credential store")),
        },
        Some(Command::Update { check }) => sensei::update::run(check),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            if error.is::<Cancelled>() {
                eprintln!("{error}");
                // The conventional exit code after Ctrl+C.
                return std::process::ExitCode::from(130);
            }
            if !error.is::<Reported>() {
                eprintln!("sensei: {error:#}");
            }
            std::process::ExitCode::FAILURE
        }
    }
}

fn configure_model_cache() {
    if std::env::var_os("FASTEMBED_CACHE_DIR").is_none() && std::env::var_os("HF_HOME").is_none() {
        let Ok(dir) = sensei::paths::sensei_dir() else {
            return;
        };
        let cache = dir.join("models");
        // FastEmbed's Candle backend configures its cache through the environment.
        // SAFETY: This runs on the main thread before starting the Tokio runtime or any workers.
        unsafe { std::env::set_var("FASTEMBED_CACHE_DIR", cache) };
    }
}
