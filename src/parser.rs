//! Recursive-descent parser with a Pratt expression core.
//!
//! The parser consumes the token stream from [`crate::lexer`] and produces an
//! [`ast::Program`]. It reports every syntactic error it can find rather than
//! stopping at the first one: statements recover by skipping to the next `;` or
//! `}`, and top-level items recover by skipping to the next `fn`.
//!
//! Grammar (informal):
//!
//! ```text
//! program  := fn* EOF
//! fn       := 'fn' ident '(' params? ')' '->' type contract* block
//! params   := param (',' param)*
//! param    := ident ':' type
//! contract := ('requires' | 'ensures') expr ';'?
//! type     := 'Int' | 'Bool' | 'Array' '<' type '>' | '{' ident ':' type '|' expr '}'
//! block    := '{' stmt* '}'
//! stmt     := 'let' ident (':' type)? '=' expr ';'
//!           | ident '=' expr ';'
//!           | 'return' expr? ';'
//!           | 'if' expr block ('else' (block | if))?
//!           | 'while' expr block
//!           | expr ';'
//! ```

use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::lexer::{Token, TokenKind};
use crate::source::Span;

/// Stable diagnostic codes emitted by the parser.
pub mod codes {
    /// A token appeared where the grammar did not allow it.
    pub const UNEXPECTED_TOKEN: &str = "E0100";
    /// A required token (such as `;`) was missing.
    pub const EXPECTED_TOKEN: &str = "E0101";
    /// A type name is not part of the language.
    pub const UNKNOWN_TYPE: &str = "E0102";
    /// A call to the builtin `len` had the wrong number of arguments.
    pub const BAD_LEN_ARITY: &str = "E0103";
    /// A contract clause must be `requires` or `ensures`.
    pub const MISSING_RETURN_TYPE: &str = "E0104";
}

/// A syntax error with the span it should be reported at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub code: &'static str,
    pub span: Span,
    pub message: String,
    pub label: String,
    pub help: Option<String>,
}

impl ParseError {
    fn new(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        let message = message.into();
        ParseError {
            code,
            span,
            label: String::new(),
            message,
            help: None,
        }
    }

    fn unexpected(token: &Token, expected: &str) -> Self {
        ParseError {
            code: codes::UNEXPECTED_TOKEN,
            span: token.span,
            message: format!("unexpected {}", token.kind.describe()),
            label: format!("expected {expected}"),
            help: None,
        }
    }

    fn expected(token: &Token, what: &str) -> Self {
        ParseError {
            code: codes::EXPECTED_TOKEN,
            span: token.span,
            message: format!("expected {what}"),
            label: format!("found {}", token.kind.describe()),
            help: None,
        }
    }
}

type PResult<T> = Result<T, ParseError>;

/// Parse `tokens` into a program, appending syntax errors to `diagnostics`.
///
/// Always returns a program (possibly partial) so callers can inspect whatever
/// did parse; check `diagnostics` to decide whether the program is usable.
pub fn parse(tokens: &[Token], diagnostics: &mut Vec<Diagnostic>) -> Program {
    Parser::new(tokens, diagnostics).run()
}

struct Parser<'t, 'd> {
    tokens: &'t [Token],
    diagnostics: &'d mut Vec<Diagnostic>,
    pos: usize,
}

impl<'t, 'd> Parser<'t, 'd> {
    fn new(tokens: &'t [Token], diagnostics: &'d mut Vec<Diagnostic>) -> Self {
        Parser {
            tokens,
            diagnostics,
            pos: 0,
        }
    }

    /// Records a syntax error and keeps parsing. Recovery is the caller's job.
    fn report(&mut self, error: ParseError) {
        self.diagnostics.push(error.into_diagnostic());
    }

    fn run(mut self) -> Program {
        let mut functions = Vec::new();
        let start = self.current().span;
        loop {
            if self.at(&TokenKind::Eof) {
                break;
            }
            if self.at(&TokenKind::Fn) {
                match self.parse_fn() {
                    Ok(function) => functions.push(function),
                    Err(error) => {
                        self.report(error);
                        self.skip_to_next_function();
                    }
                }
            } else {
                let token = self.current();
                self.report(
                    ParseError::unexpected(token, "`fn` at the top level")
                        .with_help("Veri files contain only function declarations"),
                );
                self.skip_to_next_function();
            }
        }
        let span = match (functions.first(), functions.last()) {
            (Some(first), Some(last)) => first.span.to(last.span),
            _ => start,
        };
        Program { functions, span }
    }

    // ----- token helpers ----------------------------------------------------

    fn current(&self) -> &'t Token {
        // The token stream always ends with `Eof`, so clamping is safe.
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.current().kind
    }

    fn at(&self, kind: &TokenKind) -> bool {
        self.peek_kind() == kind
    }

    fn advance(&mut self) -> &'t Token {
        let token = self.current();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        token
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, what: &str) -> PResult<&'t Token> {
        if self.at(kind) {
            Ok(self.advance())
        } else {
            Err(ParseError::expected(self.current(), what))
        }
    }

    fn expect_ident(&mut self, what: &str) -> PResult<Ident> {
        match &self.current().kind {
            TokenKind::Ident(name) => {
                let ident = Ident::new(name.clone(), self.current().span);
                self.advance();
                Ok(ident)
            }
            _ => Err(ParseError::expected(self.current(), what)),
        }
    }

    // ----- error recovery ---------------------------------------------------

    fn skip_to_next_function(&mut self) {
        while !self.at(&TokenKind::Eof) && !self.at(&TokenKind::Fn) {
            self.advance();
        }
    }

    fn skip_to_statement_boundary(&mut self) {
        while !self.at(&TokenKind::Eof)
            && !self.at(&TokenKind::Semi)
            && !self.at(&TokenKind::RBrace)
        {
            self.advance();
        }
        self.eat(&TokenKind::Semi);
    }

    // ----- declarations -----------------------------------------------------

    fn parse_fn(&mut self) -> PResult<FnDecl> {
        let start = self.expect(&TokenKind::Fn, "`fn`")?.span;
        let name = self.expect_ident("a function name")?;
        self.expect(&TokenKind::LParen, "`(` after the function name")?;

        let mut params = Vec::new();
        if !self.at(&TokenKind::RParen) {
            loop {
                let param_start = self.current().span;
                let param_name = self.expect_ident("a parameter name")?;
                self.expect(&TokenKind::Colon, "`:` after the parameter name")?;
                let ty = self.parse_type()?;
                let span = param_start.to(self.previous_span());
                params.push(Param {
                    name: param_name,
                    ty,
                    span,
                });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
                if self.at(&TokenKind::RParen) {
                    break; // tolerate a trailing comma
                }
            }
        }
        self.expect(&TokenKind::RParen, "`)` after the parameters")?;

        if !self.eat(&TokenKind::Arrow) {
            return Err(
                ParseError::expected(self.current(), "`->` and a return type").with_code_and_help(
                    codes::MISSING_RETURN_TYPE,
                    Some("every function declares its result type, e.g. `-> Int`".to_string()),
                ),
            );
        }
        let return_type = self.parse_type()?;

        let mut contracts = Vec::new();
        while self.at(&TokenKind::Requires) || self.at(&TokenKind::Ensures) {
            contracts.push(self.parse_contract()?);
        }

        let body = self.parse_block()?;
        let span = start.to(body.span);
        Ok(FnDecl {
            name,
            params,
            return_type,
            contracts,
            body,
            span,
        })
    }

    fn parse_contract(&mut self) -> PResult<Contract> {
        let keyword = self.advance();
        let kind = match keyword.kind {
            TokenKind::Requires => ContractKind::Requires,
            TokenKind::Ensures => ContractKind::Ensures,
            _ => unreachable!("caller checked the keyword"),
        };
        let predicate = self.parse_expr()?;
        // Semicolons after contracts are optional; accept them for ergonomics.
        self.eat(&TokenKind::Semi);
        let span = keyword.span.to(predicate.span);
        Ok(Contract {
            kind,
            predicate,
            span,
        })
    }

    fn parse_block(&mut self) -> PResult<Block> {
        let open = self.expect(&TokenKind::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        loop {
            if self.at(&TokenKind::RBrace) || self.at(&TokenKind::Eof) {
                break;
            }
            if self.eat(&TokenKind::Semi) {
                continue; // tolerate stray semicolons
            }
            match self.parse_stmt() {
                Ok(stmt) => stmts.push(stmt),
                Err(error) => {
                    // Report and resynchronize at the next statement boundary
                    // so one bad statement does not hide the rest.
                    self.report(error);
                    self.skip_to_statement_boundary();
                    if self.at(&TokenKind::Eof) {
                        break;
                    }
                }
            }
        }
        let close = self.expect(&TokenKind::RBrace, "`}` to close the block")?;
        Ok(Block::new(stmts, open.span.to(close.span)))
    }

    // ----- statements -------------------------------------------------------

    fn parse_stmt(&mut self) -> PResult<Stmt> {
        match self.peek_kind() {
            TokenKind::Let => self.parse_let(),
            TokenKind::Return => self.parse_return(),
            TokenKind::If => self.parse_if(),
            TokenKind::While => self.parse_while(),
            _ => self.parse_expr_or_assign(),
        }
    }

    fn parse_let(&mut self) -> PResult<Stmt> {
        let start = self.advance().span;
        let name = self.expect_ident("a variable name after `let`")?;
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "`=` in a `let` binding")?;
        let initializer = self.parse_expr()?;
        let semi = self.expect(&TokenKind::Semi, "`;` after the binding")?;
        let span = start.to(semi.span);
        Ok(Stmt::new(
            StmtKind::Let {
                name,
                ty,
                initializer,
            },
            span,
        ))
    }

    fn parse_return(&mut self) -> PResult<Stmt> {
        let start = self.advance().span;
        let value = if self.at(&TokenKind::Semi) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        let semi = self.expect(&TokenKind::Semi, "`;` after `return`")?;
        Ok(Stmt::new(StmtKind::Return(value), start.to(semi.span)))
    }

    fn parse_if(&mut self) -> PResult<Stmt> {
        let start = self.advance().span;
        let condition = self.parse_expr()?;
        let then_branch = self.parse_block()?;
        let mut end = then_branch.span;
        let else_branch = if self.eat(&TokenKind::Else) {
            if self.at(&TokenKind::If) {
                let nested = self.parse_if()?;
                end = nested.span;
                Some(Block::new(vec![nested], end))
            } else {
                let block = self.parse_block()?;
                end = block.span;
                Some(block)
            }
        } else {
            None
        };
        Ok(Stmt::new(
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            },
            start.to(end),
        ))
    }

    fn parse_while(&mut self) -> PResult<Stmt> {
        let start = self.advance().span;
        let condition = self.parse_expr()?;
        let body = self.parse_block()?;
        let span = start.to(body.span);
        Ok(Stmt::new(StmtKind::While { condition, body }, span))
    }

    fn parse_expr_or_assign(&mut self) -> PResult<Stmt> {
        let expr = self.parse_expr()?;
        if self.eat(&TokenKind::Eq) {
            let target = match expr.kind {
                ExprKind::Var(name) => Ident::new(name, expr.span),
                _ => {
                    return Err(ParseError::new(
                        codes::UNEXPECTED_TOKEN,
                        expr.span,
                        "only variables can be assigned to",
                    )
                    .with_label("not a variable"))
                }
            };
            let value = self.parse_expr()?;
            let semi = self.expect(&TokenKind::Semi, "`;` after the assignment")?;
            return Ok(Stmt::new(
                StmtKind::Assign { target, value },
                expr.span.to(semi.span),
            ));
        }
        let semi = self.expect(&TokenKind::Semi, "`;` after the expression")?;
        let span = expr.span.to(semi.span);
        Ok(Stmt::new(StmtKind::Expr(expr), span))
    }

    // ----- types ------------------------------------------------------------

    fn parse_type(&mut self) -> PResult<Type> {
        let token = self.current();
        match &token.kind {
            TokenKind::Ident(name) => match name.as_str() {
                "Int" => {
                    self.advance();
                    Ok(Type::Int)
                }
                "Bool" => {
                    self.advance();
                    Ok(Type::Bool)
                }
                "Array" => {
                    self.advance();
                    self.expect(&TokenKind::Lt, "`<` after `Array`")?;
                    let inner = self.parse_type()?;
                    self.expect(&TokenKind::Gt, "`>` to close the array type")?;
                    Ok(Type::Array(Box::new(inner)))
                }
                other => {
                    let span = token.span;
                    let name = other.to_string();
                    self.advance();
                    Err(ParseError::new(
                        codes::UNKNOWN_TYPE,
                        span,
                        format!("unknown type `{name}`"),
                    )
                    .with_label("not a type")
                    .with_help("Veri has `Int`, `Bool`, `Array<T>` and refinement `{ x: T | p }`"))
                }
            },
            TokenKind::LBrace => {
                let open = self.advance().span;
                let binder = self.expect_ident("a refinement binder name")?;
                self.expect(&TokenKind::Colon, "`:` after the binder")?;
                let base = self.parse_type()?;
                self.expect(&TokenKind::Pipe, "`|` before the refinement predicate")?;
                let predicate = self.parse_expr()?;
                let close = self.expect(&TokenKind::RBrace, "`}` to close the refinement")?;
                Ok(Type::Refined(Box::new(RefinedType {
                    binder,
                    base,
                    predicate,
                    span: open.to(close.span),
                })))
            }
            _ => Err(ParseError::expected(
                token,
                "a type such as `Int`, `Bool` or `Array<Int>`",
            )),
        }
    }

    // ----- expressions ------------------------------------------------------

    fn parse_expr(&mut self) -> PResult<Expr> {
        self.parse_bp(0)
    }

    fn parse_bp(&mut self, min_bp: u8) -> PResult<Expr> {
        let mut lhs = self.parse_unary()?;
        while let Some((op, left_bp, right_bp)) = self.peek_binop() {
            if left_bp < min_bp {
                break;
            }
            self.advance();
            let rhs = self.parse_bp(right_bp)?;
            let span = lhs.span.to(rhs.span);
            lhs = Expr::binary(op, lhs, rhs, span);
        }
        Ok(lhs)
    }

    /// Binding powers for the binary operators, loosest first.
    fn peek_binop(&self) -> Option<(BinOp, u8, u8)> {
        let (op, bp) = match self.peek_kind() {
            TokenKind::PipePipe => (BinOp::Or, 1),
            TokenKind::AmpAmp => (BinOp::And, 3),
            TokenKind::EqEq => (BinOp::Eq, 5),
            TokenKind::NotEq => (BinOp::Ne, 5),
            TokenKind::Lt => (BinOp::Lt, 7),
            TokenKind::Le => (BinOp::Le, 7),
            TokenKind::Gt => (BinOp::Gt, 7),
            TokenKind::Ge => (BinOp::Ge, 7),
            TokenKind::Plus => (BinOp::Add, 9),
            TokenKind::Minus => (BinOp::Sub, 9),
            TokenKind::Star => (BinOp::Mul, 11),
            TokenKind::Slash => (BinOp::Div, 11),
            TokenKind::Percent => (BinOp::Rem, 11),
            _ => return None,
        };
        Some((op, bp, bp + 1))
    }

    fn parse_unary(&mut self) -> PResult<Expr> {
        match self.peek_kind() {
            TokenKind::Minus => {
                let start = self.advance().span;
                let operand = self.parse_unary()?;
                let span = start.to(operand.span);
                Ok(Expr::unary(UnOp::Neg, operand, span))
            }
            TokenKind::Bang => {
                let start = self.advance().span;
                let operand = self.parse_unary()?;
                let span = start.to(operand.span);
                Ok(Expr::unary(UnOp::Not, operand, span))
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> PResult<Expr> {
        let mut expr = self.parse_primary()?;
        while self.at(&TokenKind::LBracket) {
            self.advance();
            let index = self.parse_expr()?;
            let close = self.expect(&TokenKind::RBracket, "`]` after the index")?;
            let span = expr.span.to(close.span);
            expr = Expr::new(
                ExprKind::Index {
                    array: Box::new(expr),
                    index: Box::new(index),
                },
                span,
            );
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> PResult<Expr> {
        let token = self.current();
        match token.kind.clone() {
            TokenKind::Int(value) => {
                self.advance();
                Ok(Expr::int(value, token.span))
            }
            TokenKind::True => {
                self.advance();
                Ok(Expr::bool(true, token.span))
            }
            TokenKind::False => {
                self.advance();
                Ok(Expr::bool(false, token.span))
            }
            TokenKind::LParen => {
                self.advance();
                let inner = self.parse_expr()?;
                let close = self.expect(&TokenKind::RParen, "`)` to close the group")?;
                Ok(Expr::new(inner.kind, token.span.to(close.span)))
            }
            TokenKind::LBracket => {
                self.advance();
                let mut items = Vec::new();
                if !self.at(&TokenKind::RBracket) {
                    loop {
                        items.push(self.parse_expr()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        if self.at(&TokenKind::RBracket) {
                            break; // trailing comma
                        }
                    }
                }
                let close = self.expect(&TokenKind::RBracket, "`]` to close the array literal")?;
                Ok(Expr::new(
                    ExprKind::ArrayLit(items),
                    token.span.to(close.span),
                ))
            }
            TokenKind::Ident(name) => {
                self.advance();
                let is_call = self.at(&TokenKind::LParen);
                if !is_call {
                    return Ok(Expr::var(name, token.span));
                }
                self.advance(); // '('
                let mut args = Vec::new();
                if !self.at(&TokenKind::RParen) {
                    loop {
                        args.push(self.parse_expr()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        if self.at(&TokenKind::RParen) {
                            break; // trailing comma
                        }
                    }
                }
                let close = self.expect(&TokenKind::RParen, "`)` after the arguments")?;
                let span = token.span.to(close.span);

                if name == "len" {
                    if args.len() != 1 {
                        return Err(ParseError::new(
                            codes::BAD_LEN_ARITY,
                            span,
                            format!("`len` takes exactly one argument, but got {}", args.len()),
                        )
                        .with_label("wrong number of arguments"));
                    }
                    let arg = args.pop().expect("checked length");
                    return Ok(Expr::new(ExprKind::Len(Box::new(arg)), span));
                }

                Ok(Expr::new(
                    ExprKind::Call {
                        callee: Ident::new(name, token.span),
                        args,
                    },
                    span,
                ))
            }
            _ => Err(ParseError::unexpected(
                token,
                "an expression such as `1`, `x`, `f(x)` or `[1, 2]`",
            )),
        }
    }

    fn previous_span(&self) -> Span {
        let idx = self.pos.saturating_sub(1).min(self.tokens.len() - 1);
        self.tokens[idx].span
    }
}

impl ParseError {
    fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    fn with_code_and_help(mut self, code: &'static str, help: Option<String>) -> Self {
        self.code = code;
        self.help = help;
        self
    }

    fn into_diagnostic(self) -> Diagnostic {
        Diagnostic {
            severity: crate::source::Severity::Error,
            code: self.code,
            message: self.message,
            primary: self.span,
            label: self.label,
            secondary: Vec::new(),
            notes: Vec::new(),
            help: self.help,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer;

    /// Parse a source string, asserting that it has no diagnostics.
    fn parse_ok(src: &str) -> Program {
        let lexed = lexer::lex(src);
        assert!(
            lexed.diagnostics.is_empty(),
            "lex errors: {:?}",
            lexed.diagnostics
        );
        let mut diagnostics = Vec::new();
        let program = parse(&lexed.tokens, &mut diagnostics);
        assert!(diagnostics.is_empty(), "parse errors: {:#?}", diagnostics);
        program
    }

    fn parse_err(src: &str) -> Vec<Diagnostic> {
        let lexed = lexer::lex(src);
        let mut diagnostics = lexed.diagnostics;
        parse(&lexed.tokens, &mut diagnostics);
        diagnostics
    }

    /// The example from the specification: all four constructs at once.
    const TARGET: &str = r#"
fn safe_div(a: Int, b: { x: Int | x != 0 }) -> Int {
    return a / b;
}

fn get_element(arr: Array<Int>, idx: { i: Int | i >= 0 }) -> Int
    requires idx < len(arr)
{
    return arr[idx];
}

fn main() -> Int {
    let nums = [10, 20, 30];
    let val = get_element(nums, 1);
    return safe_div(val, 2);
}
"#;

    #[test]
    fn parses_the_target_example() {
        let program = parse_ok(TARGET);
        assert_eq!(program.functions.len(), 3);
        let names: Vec<&str> = program
            .functions
            .iter()
            .map(|f| f.name.name.as_str())
            .collect();
        assert_eq!(names, vec!["safe_div", "get_element", "main"]);
    }

    #[test]
    fn refinement_parameter_is_parsed() {
        let program = parse_ok(TARGET);
        let safe_div = program.function("safe_div").expect("safe_div");
        assert_eq!(safe_div.params.len(), 2);
        assert_eq!(safe_div.return_type, Type::Int);

        let refined = &safe_div.params[1].ty;
        let inner = match refined {
            Type::Refined(inner) => inner,
            other => panic!("expected a refinement type, got {other}"),
        };
        assert_eq!(inner.binder.name, "x");
        assert_eq!(inner.base, Type::Int);
        assert_eq!(inner.predicate.to_string(), "(x != 0)");
        // A refinement of Int stays Copy.
        assert!(refined.is_copy());
    }

    #[test]
    fn array_parameter_and_len_builtin() {
        let program = parse_ok(TARGET);
        let get_element = program.function("get_element").expect("get_element");
        assert_eq!(
            get_element.params[0].ty,
            Type::Array(Box::new(Type::Int)),
            "array parameter"
        );
        assert!(get_element.params[0].ty.is_move_only());

        let requires: Vec<String> = get_element
            .requires()
            .map(|c| c.predicate.to_string())
            .collect();
        assert_eq!(requires, vec!["(idx < len(arr))"]);

        let StmtKind::Return(Some(expr)) = &get_element.body.stmts[0].kind else {
            panic!("expected a return statement");
        };
        assert_eq!(expr.to_string(), "arr[idx]");
        assert!(matches!(expr.kind, ExprKind::Index { .. }));
    }

    #[test]
    fn contracts_attach_to_the_function_in_order() {
        let src = r#"
fn f(x: Int) -> Int
    requires x > 0
    ensures x >= 1;
    requires x < 100
{
    return x;
}
"#;
        let program = parse_ok(src);
        let f = program.function("f").expect("f");
        assert_eq!(f.contracts.len(), 3);
        assert_eq!(f.contracts[0].kind, ContractKind::Requires);
        assert_eq!(f.contracts[1].kind, ContractKind::Ensures);
        assert_eq!(f.contracts[2].kind, ContractKind::Requires);
        assert_eq!(f.requires().count(), 2);
        assert_eq!(f.ensures().count(), 1);
    }

    #[test]
    fn let_without_annotation_and_with_annotation() {
        let src = r#"
fn main() -> Int {
    let a = 1;
    let b: Int = a + 2;
    let c: Array<Int> = [1, 2, 3];
    return b + len(c);
}
"#;
        let program = parse_ok(src);
        let main = program.main_function().expect("main");
        assert_eq!(main.body.stmts.len(), 4);

        let StmtKind::Let { ty, .. } = &main.body.stmts[0].kind else {
            panic!("expected let");
        };
        assert_eq!(*ty, None);

        let StmtKind::Let { ty, name, .. } = &main.body.stmts[1].kind else {
            panic!("expected let");
        };
        assert_eq!(*ty, Some(Type::Int));
        assert_eq!(name.name, "b");

        let StmtKind::Let { ty, .. } = &main.body.stmts[2].kind else {
            panic!("expected let");
        };
        assert_eq!(*ty, Some(Type::Array(Box::new(Type::Int))));
    }

    #[test]
    fn pratt_precedence_and_associativity() {
        fn expr_of(src: &str) -> String {
            let program = parse_ok(&format!("fn f() -> Int {{ return {src}; }}"));
            let f = program.function("f").expect("f");
            let StmtKind::Return(Some(expr)) = &f.body.stmts[0].kind else {
                panic!("expected return");
            };
            expr.to_string()
        }

        assert_eq!(expr_of("1 + 2 * 3"), "(1 + (2 * 3))");
        assert_eq!(expr_of("1 * 2 + 3"), "((1 * 2) + 3)");
        assert_eq!(expr_of("1 - 2 - 3"), "((1 - 2) - 3)");
        assert_eq!(expr_of("1 + 2 == 3"), "((1 + 2) == 3)");
        assert_eq!(expr_of("a || b && c"), "(a || (b && c))");
        assert_eq!(expr_of("!a && b"), "((!a) && b)");
        assert_eq!(expr_of("-x * 2"), "((-x) * 2)");
        assert_eq!(expr_of("(1 + 2) * 3"), "((1 + 2) * 3)");
        assert_eq!(expr_of("a < b == true"), "((a < b) == true)");
        assert_eq!(expr_of("arr[0] + arr[1]"), "(arr[0] + arr[1])");
    }

    #[test]
    fn array_literal_span_covers_brackets() {
        let src = "fn f() -> Int { let a = [10, 20]; return 0; }";
        let program = parse_ok(src);
        let f = program.function("f").expect("f");
        let StmtKind::Let { initializer, .. } = &f.body.stmts[0].kind else {
            panic!("expected let");
        };
        assert_eq!(initializer.span.slice(src), "[10, 20]");
        assert!(matches!(&initializer.kind, ExprKind::ArrayLit(items) if items.len() == 2));
    }

    #[test]
    fn call_and_index_spans_are_exact() {
        let src = "fn f() -> Int { return get_element(nums, 1); }";
        let program = parse_ok(src);
        let f = program.function("f").expect("f");
        let StmtKind::Return(Some(expr)) = &f.body.stmts[0].kind else {
            panic!("expected return");
        };
        assert_eq!(expr.span.slice(src), "get_element(nums, 1)");
        let ExprKind::Call { callee, args } = &expr.kind else {
            panic!("expected call");
        };
        assert_eq!(callee.name, "get_element");
        assert_eq!(args.len(), 2);
        assert_eq!(args[0].span.slice(src), "nums");
    }

    #[test]
    fn nested_refinement_types_parse() {
        let src = "fn f(a: { x: Int | x > 0 }) -> { y: Int | y >= 0 } { return a; }";
        let program = parse_ok(src);
        let f = program.function("f").expect("f");
        assert!(matches!(f.return_type, Type::Refined(_)));
        assert_eq!(f.return_type.to_string(), "{ y: Int | (y >= 0) }");
        assert!(f.params[0].ty.is_copy());
    }

    #[test]
    fn refinement_over_arrays_is_move_only() {
        let src = "fn f(a: { x: Array<Int> | len(x) > 0 }) -> Int { return 0; }";
        let program = parse_ok(src);
        let f = program.function("f").expect("f");
        assert!(f.params[0].ty.is_move_only());
        assert!(matches!(f.params[0].ty.base(), Type::Array(_)));
    }

    #[test]
    fn control_flow_statements_parse() {
        let src = r#"
fn main() -> Int {
    let x = 0;
    if x < 10 {
        x = x + 1;
    } else if x == 10 {
        x = 0;
    } else {
        return -1;
    }
    while x < 100 {
        x = x + 1;
    }
    return x;
}
"#;
        let program = parse_ok(src);
        let main = program.main_function().expect("main");
        assert!(matches!(main.body.stmts[1].kind, StmtKind::If { .. }));
        assert!(matches!(main.body.stmts[2].kind, StmtKind::While { .. }));

        let StmtKind::If { else_branch, .. } = &main.body.stmts[1].kind else {
            panic!("expected if");
        };
        let else_block = else_branch.as_ref().expect("else branch");
        // `else if` nests as a single-statement block.
        assert_eq!(else_block.stmts.len(), 1);
        assert!(matches!(else_block.stmts[0].kind, StmtKind::If { .. }));
    }

    #[test]
    fn assignment_to_a_non_variable_is_rejected() {
        let diagnostics = parse_err("fn f() -> Int { 1 = 2; }");
        assert!(diagnostics
            .iter()
            .any(|d| d.message.contains("only variables can be assigned to")));
    }

    #[test]
    fn missing_semicolon_is_reported_at_the_offending_token() {
        let src = "fn f() -> Int {\n    let x = 1\n    return x;\n}";
        let diagnostics = parse_err(src);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
        let diag = &diagnostics[0];
        assert!(diag.message.contains("`;`"), "{}", diag.message);
        assert_eq!(diag.position(src), "3:5");
    }

    #[test]
    fn every_bad_statement_is_reported_after_recovery() {
        let src = "fn f() -> Int {\n    let a = ;\n    let b = ;\n    return 1;\n}";
        let diagnostics = parse_err(src);
        assert_eq!(diagnostics.len(), 2, "{diagnostics:#?}");
        let lines: Vec<String> = diagnostics.iter().map(|d| d.position(src)).collect();
        assert_eq!(lines, vec!["2:13", "3:13"]);
    }

    #[test]
    fn missing_return_type_is_a_specific_error() {
        let src = "fn f() { return 1; }";
        let diagnostics = parse_err(src);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, codes::MISSING_RETURN_TYPE);
        assert!(diagnostics[0]
            .help
            .as_deref()
            .unwrap_or("")
            .contains("-> Int"));
    }

    #[test]
    fn unknown_type_names_are_reported_with_a_help() {
        let src = "fn f(a: Str) -> Int { return 0; }";
        let diagnostics = parse_err(src);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, codes::UNKNOWN_TYPE);
        assert!(diagnostics[0].message.contains("Str"));
        assert!(diagnostics[0]
            .help
            .as_deref()
            .unwrap_or("")
            .contains("Array<T>"));
    }

    #[test]
    fn top_level_non_function_is_rejected() {
        let diagnostics = parse_err("let x = 1;");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, codes::UNEXPECTED_TOKEN);
        assert!(diagnostics[0]
            .help
            .as_deref()
            .unwrap_or("")
            .contains("only function declarations"));
    }

    #[test]
    fn len_requires_exactly_one_argument() {
        let diagnostics = parse_err("fn f() -> Int { return len(); }");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, codes::BAD_LEN_ARITY);
        assert!(diagnostics[0].message.contains("exactly one argument"));
    }

    #[test]
    fn parser_recovers_and_reports_multiple_functions() {
        let src = r#"
fn good(a: Int) -> Int { return a; }

fn bad(a: Str) -> Int { return 0; }

fn also_bad( -> Int { return 1; }

fn last() -> Int { return 3; }
"#;
        let diagnostics = parse_err(src);
        assert!(diagnostics.len() >= 2, "{diagnostics:#?}");
        let program = {
            let lexed = lexer::lex(src);
            let mut ignored = Vec::new();
            parse(&lexed.tokens, &mut ignored)
        };
        let names: Vec<&str> = program
            .functions
            .iter()
            .map(|f| f.name.name.as_str())
            .collect();
        assert_eq!(names, vec!["good", "last"]);
    }

    #[test]
    fn missing_closing_brace_is_reported() {
        let src = "fn f() -> Int {\n    return 1;\n";
        let diagnostics = parse_err(src);
        assert!(!diagnostics.is_empty());
        assert!(diagnostics
            .iter()
            .any(|d| d.message.contains("`}`") || d.label.contains("end of file")));
    }

    #[test]
    fn trailing_commas_are_accepted_in_calls_arrays_and_params() {
        let src = "fn f(a: Int,) -> Int { let xs = [1, 2,]; return g(a,); } fn g(b: Int) -> Int { return b; }";
        let program = parse_ok(src);
        assert_eq!(program.functions.len(), 2);
        assert_eq!(program.function("g").expect("g").params.len(), 1);
    }

    #[test]
    fn empty_program_is_valid() {
        let program = parse_ok("");
        assert!(program.functions.is_empty());
    }

    #[test]
    fn function_span_covers_the_declaration() {
        let src = "fn f(a: Int) -> Int {\n    return a;\n}\n";
        let program = parse_ok(src);
        let f = program.function("f").expect("f");
        assert_eq!(f.span.start, 0);
        assert_eq!(f.span.end as usize, src.trim_end().len());
    }

    #[test]
    fn comments_do_not_disturb_parsing() {
        let src = r#"
// line comment
fn main() -> Int {
    /* inline */ let x = 1; // after
    return x; /* trailing */
}
"#;
        let program = parse_ok(src);
        assert_eq!(program.functions.len(), 1);
    }
}
