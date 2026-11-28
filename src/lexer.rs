//! The Veri lexer.
//!
//! The lexer is a hand-written scanner over the source bytes. It produces
//! [`Token`]s carrying byte [`Span`]s and never panics on malformed input: bad
//! characters, unterminated comments and out-of-range integer literals are
//! reported as diagnostics and lexing continues, so the parser can still see
//! the rest of the file.

use crate::diagnostic::Diagnostic;
use crate::source::Span;

/// Stable diagnostic codes emitted by the lexer.
pub mod codes {
    /// A character that cannot start any token.
    pub const INVALID_CHARACTER: &str = "E0001";
    /// A `/*` comment that is never closed.
    pub const UNTERMINATED_COMMENT: &str = "E0002";
    /// An integer literal that does not fit in a signed 64-bit integer.
    pub const INTEGER_OUT_OF_RANGE: &str = "E0003";
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenKind {
    // Keywords.
    Fn,
    Let,
    Return,
    If,
    Else,
    While,
    True,
    False,
    Requires,
    Ensures,

    Ident(String),
    Int(i64),

    // Delimiters and punctuation.
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semi,
    Arrow, // ->
    Pipe,  // |
    Eq,    // =

    // Operators.
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    AmpAmp,
    PipePipe,
    Bang,

    Eof,
}

impl TokenKind {
    /// Human description used in parser error messages.
    pub fn describe(&self) -> String {
        match self {
            TokenKind::Fn => "`fn`".into(),
            TokenKind::Let => "`let`".into(),
            TokenKind::Return => "`return`".into(),
            TokenKind::If => "`if`".into(),
            TokenKind::Else => "`else`".into(),
            TokenKind::While => "`while`".into(),
            TokenKind::True => "`true`".into(),
            TokenKind::False => "`false`".into(),
            TokenKind::Requires => "`requires`".into(),
            TokenKind::Ensures => "`ensures`".into(),
            TokenKind::Ident(name) => format!("identifier `{name}`"),
            TokenKind::Int(value) => format!("integer `{value}`"),
            TokenKind::LParen => "`(`".into(),
            TokenKind::RParen => "`)`".into(),
            TokenKind::LBrace => "`{`".into(),
            TokenKind::RBrace => "`}`".into(),
            TokenKind::LBracket => "`[`".into(),
            TokenKind::RBracket => "`]`".into(),
            TokenKind::Comma => "`,`".into(),
            TokenKind::Colon => "`:`".into(),
            TokenKind::Semi => "`;`".into(),
            TokenKind::Arrow => "`->`".into(),
            TokenKind::Pipe => "`|`".into(),
            TokenKind::Eq => "`=`".into(),
            TokenKind::Plus => "`+`".into(),
            TokenKind::Minus => "`-`".into(),
            TokenKind::Star => "`*`".into(),
            TokenKind::Slash => "`/`".into(),
            TokenKind::Percent => "`%`".into(),
            TokenKind::EqEq => "`==`".into(),
            TokenKind::NotEq => "`!=`".into(),
            TokenKind::Lt => "`<`".into(),
            TokenKind::Le => "`<=`".into(),
            TokenKind::Gt => "`>`".into(),
            TokenKind::Ge => "`>=`".into(),
            TokenKind::AmpAmp => "`&&`".into(),
            TokenKind::PipePipe => "`||`".into(),
            TokenKind::Bang => "`!`".into(),
            TokenKind::Eof => "end of file".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

/// Result of lexing: all tokens (always ending with [`TokenKind::Eof`]) plus
/// any errors encountered.
#[derive(Clone, Debug, Default)]
pub struct LexResult {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Tokenize `src`.
pub fn lex(src: &str) -> LexResult {
    Lexer::new(src).run()
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Lexer {
            src,
            pos: 0,
            tokens: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn run(mut self) -> LexResult {
        while let Some(ch) = self.peek() {
            let start = self.pos;
            match ch {
                c if c.is_whitespace() => {
                    self.bump();
                }
                '/' if self.peek_second() == Some('/') => self.line_comment(),
                '/' if self.peek_second() == Some('*') => self.block_comment(start),
                c if c.is_ascii_digit() => self.number(),
                c if is_ident_start(c) => self.identifier(),
                _ => self.punctuation(),
            }
        }
        let end = self.src.len() as u32;
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span: Span::new(end, end),
        });
        LexResult {
            tokens: self.tokens,
            diagnostics: self.diagnostics,
        }
    }

    // ----- character helpers ------------------------------------------------

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn peek_second(&self) -> Option<char> {
        let mut chars = self.src[self.pos..].chars();
        chars.next()?;
        chars.next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn span_from(&self, start: usize) -> Span {
        Span::new(start as u32, self.pos as u32)
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        self.tokens.push(Token {
            kind,
            span: self.span_from(start),
        });
    }

    fn error(&mut self, code: &'static str, start: usize, message: impl Into<String>) {
        self.diagnostics
            .push(Diagnostic::error(code, self.span_from(start), message));
    }

    // ----- trivia -----------------------------------------------------------

    fn line_comment(&mut self) {
        while let Some(ch) = self.peek() {
            if ch == '\n' {
                break;
            }
            self.bump();
        }
    }

    fn block_comment(&mut self, start: usize) {
        self.bump(); // '/'
        self.bump(); // '*'
        loop {
            match self.peek() {
                None => {
                    self.error(
                        codes::UNTERMINATED_COMMENT,
                        start,
                        "unterminated block comment",
                    );
                    if let Some(diag) = self.diagnostics.last_mut() {
                        diag.help = Some("close the comment with `*/`".to_string());
                    }
                    return;
                }
                Some('*') if self.peek_second() == Some('/') => {
                    self.bump();
                    self.bump();
                    return;
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    // ----- tokens -----------------------------------------------------------

    fn number(&mut self) {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit() || c == '_') {
            self.bump();
        }
        let text: String = self.src[start..self.pos].replace('_', "");
        match text.parse::<i64>() {
            Ok(value) => self.push(TokenKind::Int(value), start),
            Err(_) => {
                let span = self.span_from(start);
                self.diagnostics.push(
                    Diagnostic::error(
                        codes::INTEGER_OUT_OF_RANGE,
                        span,
                        format!("integer literal `{text}` does not fit in a 64-bit signed integer"),
                    )
                    .with_label("out of range")
                    .with_help("the largest supported value is 9223372036854775807"),
                );
                // Emit a placeholder token so the parser still sees a literal.
                self.push(TokenKind::Int(0), start);
            }
        }
    }

    fn identifier(&mut self) {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if is_ident_continue(c)) {
            self.bump();
        }
        let text = &self.src[start..self.pos];
        let kind = match text {
            "fn" => TokenKind::Fn,
            "let" => TokenKind::Let,
            "return" => TokenKind::Return,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "while" => TokenKind::While,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "requires" => TokenKind::Requires,
            "ensures" => TokenKind::Ensures,
            other => TokenKind::Ident(other.to_string()),
        };
        self.push(kind, start);
    }

    fn punctuation(&mut self) {
        let start = self.pos;
        let ch = self
            .bump()
            .expect("caller ensured a character is available");
        let kind = match ch {
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            '{' => TokenKind::LBrace,
            '}' => TokenKind::RBrace,
            '[' => TokenKind::LBracket,
            ']' => TokenKind::RBracket,
            ',' => TokenKind::Comma,
            ':' => TokenKind::Colon,
            ';' => TokenKind::Semi,
            '|' => {
                if self.eat('|') {
                    TokenKind::PipePipe
                } else {
                    TokenKind::Pipe
                }
            }
            '&' => {
                if self.eat('&') {
                    TokenKind::AmpAmp
                } else {
                    self.error(codes::INVALID_CHARACTER, start, "unexpected character `&`");
                    self.diagnostics
                        .last_mut()
                        .expect("just pushed")
                        .help
                        .replace("use `&&` for logical and".to_string());
                    return;
                }
            }
            '-' => {
                if self.eat('>') {
                    TokenKind::Arrow
                } else {
                    TokenKind::Minus
                }
            }
            '=' => {
                if self.eat('=') {
                    TokenKind::EqEq
                } else {
                    TokenKind::Eq
                }
            }
            '!' => {
                if self.eat('=') {
                    TokenKind::NotEq
                } else {
                    TokenKind::Bang
                }
            }
            '<' => {
                if self.eat('=') {
                    TokenKind::Le
                } else {
                    TokenKind::Lt
                }
            }
            '>' => {
                if self.eat('=') {
                    TokenKind::Ge
                } else {
                    TokenKind::Gt
                }
            }
            '+' => TokenKind::Plus,
            '*' => TokenKind::Star,
            '/' => TokenKind::Slash,
            '%' => TokenKind::Percent,
            other => {
                self.error(
                    codes::INVALID_CHARACTER,
                    start,
                    format!("unexpected character `{other}`"),
                );
                return;
            }
        };
        self.push(kind, start);
    }
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::position;

    fn kinds(src: &str) -> Vec<TokenKind> {
        let result = lex(src);
        assert!(
            result.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            result.diagnostics
        );
        result.tokens.into_iter().map(|t| t.kind).collect()
    }

    fn lex_ok(src: &str) -> Vec<Token> {
        let result = lex(src);
        assert!(
            result.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            result.diagnostics
        );
        result.tokens
    }

    #[test]
    fn keywords_and_identifiers_are_distinct() {
        assert_eq!(
            kinds("fn name if else while true false requires ensures return let"),
            vec![
                TokenKind::Fn,
                TokenKind::Ident("name".into()),
                TokenKind::If,
                TokenKind::Else,
                TokenKind::While,
                TokenKind::True,
                TokenKind::False,
                TokenKind::Requires,
                TokenKind::Ensures,
                TokenKind::Return,
                TokenKind::Let,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn identifiers_with_underscores_and_digits() {
        assert_eq!(
            kinds("_x arr_1 A9"),
            vec![
                TokenKind::Ident("_x".into()),
                TokenKind::Ident("arr_1".into()),
                TokenKind::Ident("A9".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn integers_support_underscores() {
        assert_eq!(
            kinds("0 42 1_000 9223372036854775807"),
            vec![
                TokenKind::Int(0),
                TokenKind::Int(42),
                TokenKind::Int(1_000),
                TokenKind::Int(i64::MAX),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn operators_are_maximally_munched() {
        assert_eq!(
            kinds("+ - * / % == != < <= > >= && || ! = -> |"),
            vec![
                TokenKind::Plus,
                TokenKind::Minus,
                TokenKind::Star,
                TokenKind::Slash,
                TokenKind::Percent,
                TokenKind::EqEq,
                TokenKind::NotEq,
                TokenKind::Lt,
                TokenKind::Le,
                TokenKind::Gt,
                TokenKind::Ge,
                TokenKind::AmpAmp,
                TokenKind::PipePipe,
                TokenKind::Bang,
                TokenKind::Eq,
                TokenKind::Arrow,
                TokenKind::Pipe,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn spans_are_exact_byte_ranges() {
        let tokens = lex_ok("fn f(a: Int)");
        let pairs: Vec<(&str, Span)> = tokens
            .iter()
            .map(|t| {
                (
                    &"fn f(a: Int)"[t.span.start as usize..t.span.end as usize],
                    t.span,
                )
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("fn", Span::new(0, 2)),
                ("f", Span::new(3, 4)),
                ("(", Span::new(4, 5)),
                ("a", Span::new(5, 6)),
                (":", Span::new(6, 7)),
                ("Int", Span::new(8, 11)),
                (")", Span::new(11, 12)),
                ("", Span::new(12, 12)),
            ]
        );
    }

    #[test]
    fn spans_map_to_line_and_column() {
        let src = "fn main() -> Int {\n    return 42;\n}\n";
        let tokens = lex_ok(src);
        let ret = tokens
            .iter()
            .find(|t| t.kind == TokenKind::Return)
            .expect("return token");
        let pos = position(src, ret.span.start);
        assert_eq!((pos.line, pos.column), (2, 5));

        let int = tokens
            .iter()
            .find(|t| t.kind == TokenKind::Int(42))
            .expect("int token");
        let pos = position(src, int.span.start);
        assert_eq!((pos.line, pos.column), (2, 12));
    }

    #[test]
    fn line_comments_are_skipped() {
        assert_eq!(
            kinds("let x = 1; // trailing comment\nlet y = 2;"),
            vec![
                TokenKind::Let,
                TokenKind::Ident("x".into()),
                TokenKind::Eq,
                TokenKind::Int(1),
                TokenKind::Semi,
                TokenKind::Let,
                TokenKind::Ident("y".into()),
                TokenKind::Eq,
                TokenKind::Int(2),
                TokenKind::Semi,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn block_comments_are_skipped() {
        assert_eq!(
            kinds("let /* inline */ x = /* multi\nline */ 1;"),
            vec![
                TokenKind::Let,
                TokenKind::Ident("x".into()),
                TokenKind::Eq,
                TokenKind::Int(1),
                TokenKind::Semi,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn division_operator_is_not_a_comment() {
        assert_eq!(
            kinds("a / b"),
            vec![
                TokenKind::Ident("a".into()),
                TokenKind::Slash,
                TokenKind::Ident("b".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn unterminated_block_comment_is_an_error() {
        let result = lex("let x = 1; /* oops");
        assert_eq!(result.diagnostics.len(), 1);
        let diag = &result.diagnostics[0];
        assert_eq!(diag.code, codes::UNTERMINATED_COMMENT);
        assert_eq!(diag.primary, Span::new(11, 18));
    }

    #[test]
    fn illegal_character_is_reported_once_and_lexing_continues() {
        let result = lex("let x = 1;\nlet y = 2 @ 3;");
        assert_eq!(result.diagnostics.len(), 1);
        assert_eq!(result.diagnostics[0].code, codes::INVALID_CHARACTER);
        assert_eq!(
            result.diagnostics[0]
                .primary
                .slice("let x = 1;\nlet y = 2 @ 3;"),
            "@"
        );
        assert_eq!(
            result.tokens.last().map(|t| t.kind.clone()),
            Some(TokenKind::Eof)
        );
        assert!(result.tokens.iter().any(|t| t.kind == TokenKind::Int(3)));
    }

    #[test]
    fn single_ampersand_suggests_logical_and() {
        let result = lex("a & b");
        assert_eq!(result.diagnostics.len(), 1);
        assert!(result.diagnostics[0]
            .help
            .as_deref()
            .unwrap_or_default()
            .contains("&&"));
    }

    #[test]
    fn integer_overflow_is_reported_with_a_span() {
        let src = "let x = 9223372036854775808;";
        let result = lex(src);
        assert_eq!(result.diagnostics.len(), 1);
        assert_eq!(result.diagnostics[0].code, codes::INTEGER_OUT_OF_RANGE);
        assert_eq!(
            result.diagnostics[0].primary.slice(src),
            "9223372036854775808"
        );
    }

    #[test]
    fn eof_span_is_at_end_of_source() {
        let src = "let x = 1;";
        let tokens = lex_ok(src);
        let eof = tokens.last().expect("eof");
        assert_eq!(eof.kind, TokenKind::Eof);
        assert_eq!(eof.span, Span::new(src.len() as u32, src.len() as u32));
    }

    #[test]
    fn utf8_source_positions_are_character_based() {
        // A non-ASCII character can only appear inside a comment or string
        // (strings do not exist yet), so use a comment to shift columns.
        let src = "// ✓✓\nlet x = 1;";
        let tokens = lex_ok(src);
        let let_tok = &tokens[0];
        let pos = position(src, let_tok.span.start);
        assert_eq!((pos.line, pos.column), (2, 1));
    }

    #[test]
    fn unicode_outside_comments_is_an_error() {
        let result = lex("let ✓ = 1;");
        assert_eq!(result.diagnostics.len(), 1);
        assert_eq!(result.diagnostics[0].code, codes::INVALID_CHARACTER);
        assert_eq!(result.diagnostics[0].primary.slice("let ✓ = 1;"), "✓");
    }
}
