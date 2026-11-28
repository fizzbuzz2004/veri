use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser as ClapParser, Subcommand};
use veri::ownership;
use veri::source::FileId;
use veri::types::{self, Signatures};
use veri::verifier;

#[derive(ClapParser)]
#[command(name = "veri", version, about = "Veri: a tiny verified language")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Parse and check a Veri source file (syntax, types, ownership).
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

    let program = match veri::parse_program(&text) {
        Ok(program) => program,
        Err(diagnostics) => return report(&file, &text, &diagnostics),
    };

    let (signatures, mut diagnostics) = Signatures::collect(&program);
    diagnostics.extend(types::check_calls(&program, &signatures));
    diagnostics.extend(ownership::check(&program, &signatures).diagnostics);

    // Verification only makes sense once the program is well typed and
    // ownership-checked; otherwise every unbound name would become an
    // unprovable obligation and bury the real errors in noise.
    if diagnostics.iter().any(|d| d.is_error()) {
        return report(&file, &text, &diagnostics);
    }

    let verification = verifier::verify(&program, &signatures);
    if !verification.is_ok() {
        return report(&file, &text, &verification.diagnostics);
    }

    println!(
        "{}: checked {} function{}, {} obligation{} proved",
        path.display(),
        program.functions.len(),
        if program.functions.len() == 1 {
            ""
        } else {
            "s"
        },
        verification.proven,
        if verification.proven == 1 { "" } else { "s" }
    );
    ExitCode::SUCCESS
}

fn report(file: &FileId, text: &str, diagnostics: &[veri::Diagnostic]) -> ExitCode {
    for diagnostic in diagnostics {
        diagnostic.emit(file, text);
    }
    let errors = diagnostics.iter().filter(|d| d.is_error()).count();
    eprintln!(
        "{}: {} error(s), {} warning(s)",
        file,
        errors,
        diagnostics.len() - errors
    );
    ExitCode::FAILURE
}
