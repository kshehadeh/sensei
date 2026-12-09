use clap::Parser;
use sensei::cli::{Cli, Command};

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Devices => sensei::backend::devices().map(|devices| {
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
        Command::Record(args) => sensei::recorder::record(args),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sensei: {error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
