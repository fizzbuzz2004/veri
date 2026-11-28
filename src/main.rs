use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser as ClapParser, Subcommand};
use veri::source::FileId;

#[derive(ClapParser)]
#[command(name = "veri", version, about = "Veri: a tiny verified language")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Parse and check a Veri source file.
    Check {
        /// Path to the `.veri` source file.
        file: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Check { file } => check(&file),
    }
}

fn check(path: &PathBuf) -> ExitCode {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("error: cannot read {}: {err}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let file = FileId::new(path.display().to_string());

    match veri::parse_program(&text) {
        Ok(program) => {
            println!(
                "{}: parsed {} function{}",
                path.display(),
                program.functions.len(),
                if program.functions.len() == 1 {
                    ""
                } else {
                    "s"
                }
            );
            ExitCode::SUCCESS
        }
        Err(diagnostics) => {
            for diagnostic in &diagnostics {
                diagnostic.emit(&file, &text);
            }
            eprintln!("{}: {} error(s)", path.display(), diagnostics.len());
            ExitCode::FAILURE
        }
    }
}
