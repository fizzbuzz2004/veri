use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser as ClapParser, Subcommand};
use veri::ast::Program;
use veri::compiler;
use veri::ownership;
use veri::source::FileId;
use veri::types::{self, Signatures};
use veri::verifier;
use veri::vm::{Machine, Value};

#[derive(ClapParser)]
#[command(name = "veri", version, about = "Veri: a tiny verified language")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Parse, check and verify a Veri source file.
    Check {
        /// Path to the `.veri` source file.
        file: PathBuf,
    },
    /// Check, compile and execute `main`, printing its result.
    Run {
        /// Path to the `.veri` source file.
        file: PathBuf,
    },
    /// Check, compile and print the bytecode of every function.
    Disasm {
        /// Path to the `.veri` source file.
        file: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Check { file } => check(&file),
        Command::Run { file } => run(&file),
        Command::Disasm { file } => disasm(&file),
    }
}

/// A program that passed every check, with its source and signatures.
struct Checked {
    text: String,
    file: FileId,
    program: Program,
    signatures: Signatures,
    proven: usize,
}

/// Reads, parses, checks and verifies `path`, reporting diagnostics to stderr.
///
/// Every command shares this front half, so `run` and `disasm` can never
/// operate on a program that would fail `check`.
fn check_program(path: &Path) -> Result<Checked, ExitCode> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("error: cannot read {}: {err}", path.display());
            return Err(ExitCode::FAILURE);
        }
    };
    let file = FileId::new(path.display().to_string());

    let program = match veri::parse_program(&text) {
        Ok(program) => program,
        Err(diagnostics) => return Err(report(&file, &text, &diagnostics)),
    };

    let (signatures, mut diagnostics) = Signatures::collect(&program);
    diagnostics.extend(types::check_calls(&program, &signatures));
    diagnostics.extend(ownership::check(&program, &signatures).diagnostics);

    // Verification only makes sense once the program is well typed and
    // ownership-checked; otherwise every unbound name would become an
    // unprovable obligation and bury the real errors in noise.
    if diagnostics.iter().any(|d| d.is_error()) {
        return Err(report(&file, &text, &diagnostics));
    }

    let verification = verifier::verify(&program, &signatures);
    if !verification.is_ok() {
        return Err(report(&file, &text, &verification.diagnostics));
    }

    Ok(Checked {
        text,
        file,
        program,
        signatures,
        proven: verification.proven,
    })
}

fn check(path: &Path) -> ExitCode {
    match check_program(path) {
        Ok(checked) => {
            summary(path, &checked);
            ExitCode::SUCCESS
        }
        Err(code) => code,
    }
}

fn run(path: &Path) -> ExitCode {
    let checked = match check_program(path) {
        Ok(checked) => checked,
        Err(code) => return code,
    };

    let bytecode = match compiler::compile(&checked.program, &checked.signatures) {
        Ok(bytecode) => bytecode,
        Err(err) => {
            eprintln!("{}: {err}", path.display());
            return ExitCode::FAILURE;
        }
    };

    let mut machine = Machine::new(&bytecode);
    match machine.run_main() {
        Ok(value) => {
            // Print the result; a successful run always exits 0, so a program
            // result like 10 is never mistaken for a failure status.
            let _: &Value = &value;
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{}: {err}", path.display());
            ExitCode::FAILURE
        }
    }
}

fn disasm(path: &Path) -> ExitCode {
    let checked = match check_program(path) {
        Ok(checked) => checked,
        Err(code) => return code,
    };

    match compiler::compile(&checked.program, &checked.signatures) {
        Ok(bytecode) => {
            print!("{}", bytecode.disassemble());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{}: {err}", path.display());
            ExitCode::FAILURE
        }
    }
}

/// Prints the one-line summary used by `check`.
fn summary(path: &Path, checked: &Checked) {
    let functions = checked.program.functions.len();
    let proven = checked.proven;
    // Keep `text` and `file` alive for the caller's diagnostics.
    let _ = (&checked.text, &checked.file);
    println!(
        "{}: checked {functions} function{}, {proven} obligation{} proved",
        path.display(),
        if functions == 1 { "" } else { "s" },
        if proven == 1 { "" } else { "s" },
    );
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
