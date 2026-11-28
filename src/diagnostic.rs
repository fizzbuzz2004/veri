//! Compiler diagnostics, rendered with [`ariadne`].
//!
//! Every pass builds [`Diagnostic`] values instead of printing, which keeps
//! passes testable: tests can assert on codes, messages and spans without
//! capturing terminal output, and can optionally render the pretty report.

use crate::source::{position, FileId, Severity, Span};
use ariadne::{Config, Label, Report, ReportKind, Source};
use std::fmt;
use std::io::Write as _;

/// A single compile-time problem with a primary span and optional context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    /// Stable machine-readable code such as `E0002`.
    pub code: &'static str,
    pub message: String,
    pub primary: Span,
    /// Short annotation printed under the primary span.
    pub label: String,
    /// Extra spans that add context, e.g. the previous move of a value.
    pub secondary: Vec<(Span, String)>,
    pub notes: Vec<String>,
    pub help: Option<String>,
}

impl Diagnostic {
    pub fn error(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Error,
            code,
            message: message.into(),
            primary: span,
            label: String::new(),
            secondary: Vec::new(),
            notes: Vec::new(),
            help: None,
        }
    }

    pub fn warning(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Warning,
            ..Diagnostic::error(code, span, message)
        }
    }

    /// Sets the annotation shown under the primary span.
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    pub fn with_secondary(mut self, span: Span, label: impl Into<String>) -> Self {
        self.secondary.push((span, label.into()));
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    /// `line:column` of the primary span in `text`.
    pub fn position(&self, text: &str) -> String {
        position(text, self.primary.start).to_string()
    }

    /// Render with `ariadne` into a string (used by tests and `check`).
    pub fn render(&self, file: &FileId, text: &str) -> String {
        let kind = match self.severity {
            Severity::Error => ReportKind::Error,
            Severity::Warning => ReportKind::Warning,
        };
        let at = position(text, self.primary.start);
        let primary = self.primary;

        let mut labels = vec![Label::new((
            file.clone(),
            primary.start as usize..primary.end.max(primary.start + 1) as usize,
        ))
        .with_message(if self.label.is_empty() {
            self.message.clone()
        } else {
            self.label.clone()
        })];

        let mut secondary: Vec<Label<(FileId, std::ops::Range<usize>)>> = self
            .secondary
            .iter()
            .map(|(span, msg)| {
                Label::new((
                    file.clone(),
                    span.start as usize..span.end.max(span.start + 1) as usize,
                ))
                .with_message(msg.clone())
                .with_order(1)
            })
            .collect();
        labels.append(&mut secondary);

        let mut builder = Report::build(
            kind,
            (file.clone(), primary.start as usize..primary.end as usize),
        )
        .with_code(self.code)
        .with_message(format!("{} at {}", self.message, at))
        .with_config(Config::default().with_color(false));

        for label in labels {
            builder = builder.with_label(label);
        }
        for note in &self.notes {
            builder = builder.with_note(note);
        }
        if let Some(help) = &self.help {
            builder = builder.with_help(help);
        }

        let mut out = Vec::new();
        let cache = (file.clone(), Source::from(text.to_string()));
        let _ = builder.finish().write(cache, &mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Print the rendered report to stderr.
    pub fn emit(&self, file: &FileId, text: &str) {
        let rendered = self.render(file, text);
        let mut stderr = std::io::stderr().lock();
        let _ = stderr.write_all(rendered.as_bytes());
        let _ = stderr.flush();
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{}[{}]: {}", kind, self.code, self.message)?;
        if !self.label.is_empty() {
            write!(f, " ({})", self.label)?;
        }
        for note in &self.notes {
            write!(f, "\n  note: {note}")?;
        }
        if let Some(help) = &self.help {
            write!(f, "\n  help: {help}")?;
        }
        Ok(())
    }
}

/// Collects diagnostics during a pass so a single run can report many errors.
#[derive(Clone, Debug, Default)]
pub struct Diagnostics {
    items: Vec<Diagnostic>,
}

impl Diagnostics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, diagnostic: Diagnostic) {
        self.items.push(diagnostic);
    }

    pub fn extend(&mut self, diagnostics: impl IntoIterator<Item = Diagnostic>) {
        self.items.extend(diagnostics);
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// True when at least one error was reported (warnings do not count).
    pub fn has_errors(&self) -> bool {
        self.items.iter().any(Diagnostic::is_error)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Diagnostic> {
        self.items.iter()
    }

    pub fn into_vec(self) -> Vec<Diagnostic> {
        self.items
    }
}

impl IntoIterator for Diagnostics {
    type Item = Diagnostic;
    type IntoIter = std::vec::IntoIter<Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (FileId, String) {
        (
            FileId::new("test.veri"),
            "fn main() -> Int {\n    return 1 / 0;\n}\n".to_string(),
        )
    }

    #[test]
    fn reports_position_of_primary_span() {
        let (_, text) = sample();
        // `text` line 2 is `    return 1 / 0;`; byte 35 is the `/` and byte
        // 37 is the `0`, so 35 is column 16.
        let diag = Diagnostic::error("E0001", Span::new(35, 36), "violation");
        assert_eq!(diag.position(&text), "2:17");
    }

    #[test]
    fn display_includes_code_message_and_notes() {
        let diag = Diagnostic::error("E0100", Span::new(0, 2), "boom")
            .with_label("here")
            .with_note("because")
            .with_help("try this");
        let shown = diag.to_string();
        assert!(shown.contains("error[E0100]: boom"));
        assert!(shown.contains("(here)"));
        assert!(shown.contains("note: because"));
        assert!(shown.contains("help: try this"));
    }

    #[test]
    fn renders_the_offending_source_line() {
        let (file, text) = sample();
        let diag = Diagnostic::error("E0001", Span::new(35, 36), "division by zero")
            .with_label("this divisor may be zero");
        let rendered = diag.render(&file, &text);
        assert!(rendered.contains("division by zero"));
        assert!(rendered.contains("return 1 / 0;"));
        assert!(rendered.contains("this divisor may be zero"));
        assert!(rendered.contains("2:17"));
        assert!(rendered.contains("E0001"));
    }

    #[test]
    fn secondary_labels_appear_in_the_report() {
        let (file, text) = sample();
        let diag = Diagnostic::error("E0301", Span::new(35, 36), "use after move")
            .with_secondary(Span::new(35, 36), "moved here");
        let rendered = diag.render(&file, &text);
        assert!(rendered.contains("moved here"));
    }

    #[test]
    fn diagnostics_accumulate_and_track_errors() {
        let mut bag = Diagnostics::new();
        assert!(!bag.has_errors());
        bag.push(Diagnostic::warning("W0001", Span::new(0, 1), "unused"));
        assert!(!bag.has_errors());
        bag.push(Diagnostic::error("E0001", Span::new(0, 1), "bad"));
        assert!(bag.has_errors());
        assert_eq!(bag.len(), 2);
        assert_eq!(bag.into_vec().len(), 2);
    }

    #[test]
    fn position_counts_characters_not_bytes() {
        let text = "let ✓ = 1;\n";
        // The check mark is 3 bytes; the offset after it is byte 7.
        assert_eq!(position(text, 7).to_string(), "1:6");
        assert_eq!(position(text, 0).to_string(), "1:1");
        assert_eq!(position(text, text.len() as u32).to_string(), "2:1");
    }
}
