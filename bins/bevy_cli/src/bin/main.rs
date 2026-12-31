//! The `bevy` program.

use std::process::ExitCode;

use bevy_cli::commands::new::{new, NewArgs};
use clap::{Parser, Subcommand};

/// Command-line tool for the Bevy game engine
#[derive(Parser)]
#[command(name = "bevy", version, about)]
struct Cli {
    #[command(subcommand)]
    subcommand: Subcommands,
}

#[derive(Subcommand)]
enum Subcommands {
    /// Create a new project from a template
    New(NewArgs),
}

#[expect(clippy::print_stderr, reason = "This is the program's answer.")]
fn main() -> ExitCode {
    let result = match Cli::parse().subcommand {
        Subcommands::New(args) => new(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}
