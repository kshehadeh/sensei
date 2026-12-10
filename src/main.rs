use clap::Parser;
use sensei::cli::{Cli, Command};

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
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
        Some(Command::Update { check }) => sensei::update::run(check),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sensei: {error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
