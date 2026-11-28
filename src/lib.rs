//! Veri — a tiny, statically verified language.
//!
//! The pipeline is:
//!
//! ```text
//! source ──lexer──▶ tokens ──parser──▶ ast ──types──▶ typed ast
//!                                        ├─ownership──▶ move checking
//!                                        ├─verifier───▶ z3 obligations
//!                                        └─compiler───▶ bytecode ──vm──▶ value
//! ```
//!
//! Every stage reports [`diagnostic::Diagnostic`]s that the CLI renders with
//! `ariadne`.

pub mod ast;
pub mod bytecode;
pub mod compiler;
pub mod diagnostic;
pub mod lexer;
pub mod ownership;
pub mod parser;
pub mod source;
pub mod types;
pub mod verifier;
pub mod vm;

pub use diagnostic::{Diagnostic, Diagnostics};
pub use source::{FileId, Position, Severity, Span};

/// Front-end entry point: lex and parse `src`, returning the program or every
/// syntax error found. Both stages recover, so one run can report many errors.
pub fn parse_program(src: &str) -> Result<ast::Program, Vec<Diagnostic>> {
    let lexed = lexer::lex(src);
    let mut diagnostics = lexed.diagnostics;
    let program = parser::parse(&lexed.tokens, &mut diagnostics);
    if diagnostics.is_empty() {
        Ok(program)
    } else {
        Err(diagnostics)
    }
}
