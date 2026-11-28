//! Syntax tree for Veri.
//!
//! The tree is deliberately small: expressions, statements, function
//! declarations, types (including refinement types) and contract clauses.
//! Every node carries a [`Span`] so later passes can point at precise source
//! locations. Later passes attach semantic information on the side rather than
//! mutating the tree, which keeps the parser output comparable in tests.

use crate::source::Span;
use std::fmt;

/// A binary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
        }
    }

    /// True for the operators that produce a `Bool`.
    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }

    /// True for arithmetic operators, which may trigger a division check.
    pub fn is_arithmetic(self) -> bool {
        matches!(
            self,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
        )
    }

    /// True for the operators that may divide by zero.
    pub fn needs_nonzero_divisor(self) -> bool {
        matches!(self, BinOp::Div | BinOp::Rem)
    }
}

impl fmt::Display for BinOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.symbol())
    }
}

/// A unary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

impl UnOp {
    pub fn symbol(self) -> &'static str {
        match self {
            UnOp::Neg => "-",
            UnOp::Not => "!",
        }
    }
}

/// A type as written in the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    Int,
    Bool,
    Array(Box<Type>),
    /// `{ name: Base | predicate }`, where the predicate may refer to `name`.
    Refined(Box<RefinedType>),
    /// Reported by the type checker for unknown names; never produced by the
    /// parser.
    Error,
}

impl Type {
    /// The unrefined type underneath any refinements.
    pub fn base(&self) -> &Type {
        match self {
            Type::Refined(inner) => inner.base.base(),
            other => other,
        }
    }

    /// True for types whose values are copied on use rather than moved.
    ///
    /// Refinements do not change ownership: `{ x: Int | x > 0 }` is still
    /// `Copy`, while `{ a: Array<Int> | ... }` is still move-only.
    pub fn is_copy(&self) -> bool {
        matches!(self.base(), Type::Int | Type::Bool)
    }

    /// True for heap/resource types with move semantics.
    pub fn is_move_only(&self) -> bool {
        !self.is_copy()
    }

    /// The refinement predicates that apply, outermost first.
    pub fn refinements(&self) -> Vec<&RefinedType> {
        let mut out = Vec::new();
        let mut current = self;
        while let Type::Refined(inner) = current {
            out.push(inner.as_ref());
            current = &inner.base;
        }
        out
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Int => f.write_str("Int"),
            Type::Bool => f.write_str("Bool"),
            Type::Array(inner) => write!(f, "Array<{inner}>"),
            Type::Refined(refined) => write!(f, "{refined}"),
            Type::Error => f.write_str("<error>"),
        }
    }
}

/// `{ binder: Base | predicate }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefinedType {
    pub binder: Ident,
    pub base: Type,
    pub predicate: Expr,
    /// Span of the whole refinement, including the braces.
    pub span: Span,
}

impl fmt::Display for RefinedType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{{ {}: {} | {} }}",
            self.binder.name, self.base, self.predicate
        )
    }
}

/// An identifier together with the span it was written at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

impl Ident {
    pub fn new(name: impl Into<String>, span: Span) -> Self {
        Ident {
            name: name.into(),
            span,
        }
    }
}

impl fmt::Display for Ident {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

/// An expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Expr { kind, span }
    }

    pub fn int(value: i64, span: Span) -> Self {
        Expr::new(ExprKind::Int(value), span)
    }

    pub fn bool(value: bool, span: Span) -> Self {
        Expr::new(ExprKind::Bool(value), span)
    }

    pub fn var(name: impl Into<String>, span: Span) -> Self {
        Expr::new(ExprKind::Var(name.into()), span)
    }

    pub fn binary(op: BinOp, lhs: Expr, rhs: Expr, span: Span) -> Self {
        Expr::new(
            ExprKind::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            span,
        )
    }

    pub fn unary(op: UnOp, operand: Expr, span: Span) -> Self {
        Expr::new(
            ExprKind::Unary {
                op,
                operand: Box::new(operand),
            },
            span,
        )
    }

    /// Visit this expression and all of its descendants, parents first.
    pub fn walk(&self, visit: &mut impl FnMut(&Expr)) {
        visit(self);
        match &self.kind {
            ExprKind::Int(_) | ExprKind::Bool(_) | ExprKind::Var(_) => {}
            ExprKind::ArrayLit(items) => items.iter().for_each(|item| item.walk(visit)),
            ExprKind::Binary { lhs, rhs, .. } => {
                lhs.walk(visit);
                rhs.walk(visit);
            }
            ExprKind::Unary { operand, .. } => operand.walk(visit),
            ExprKind::Index { array, index } => {
                array.walk(visit);
                index.walk(visit);
            }
            ExprKind::Len(operand) => operand.walk(visit),
            ExprKind::Call { args, .. } => args.iter().for_each(|arg| arg.walk(visit)),
        }
    }
}

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            ExprKind::Int(value) => write!(f, "{value}"),
            ExprKind::Bool(value) => write!(f, "{value}"),
            ExprKind::Var(name) => f.write_str(name),
            ExprKind::ArrayLit(items) => {
                f.write_str("[")?;
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            ExprKind::Binary { op, lhs, rhs } => write!(f, "({lhs} {op} {rhs})"),
            ExprKind::Unary { op, operand } => write!(f, "({}{operand})", op.symbol()),
            ExprKind::Index { array, index } => write!(f, "{array}[{index}]"),
            ExprKind::Len(operand) => write!(f, "len({operand})"),
            ExprKind::Call { callee, args } => {
                write!(f, "{}(", callee.name)?;
                for (idx, arg) in args.iter().enumerate() {
                    if idx > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{arg}")?;
                }
                f.write_str(")")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    Int(i64),
    Bool(bool),
    Var(String),
    /// `[a, b, c]`
    ArrayLit(Vec<Expr>),
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Unary {
        op: UnOp,
        operand: Box<Expr>,
    },
    /// `arr[idx]`
    Index {
        array: Box<Expr>,
        index: Box<Expr>,
    },
    /// `len(arr)`
    Len(Box<Expr>),
    Call {
        callee: Ident,
        args: Vec<Expr>,
    },
}

/// A statement inside a function body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

impl Stmt {
    pub fn new(kind: StmtKind, span: Span) -> Self {
        Stmt { kind, span }
    }
}

impl fmt::Display for Stmt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            StmtKind::Let {
                name,
                ty,
                initializer,
            } => match ty {
                Some(ty) => write!(f, "let {}: {ty} = {initializer};", name.name),
                None => write!(f, "let {} = {initializer};", name.name),
            },
            StmtKind::Assign { target, value } => write!(f, "{} = {value};", target.name),
            StmtKind::Return(expr) => match expr {
                Some(expr) => write!(f, "return {expr};"),
                None => f.write_str("return;"),
            },
            StmtKind::Expr(expr) => write!(f, "{expr};"),
            StmtKind::If {
                condition,
                else_branch,
                ..
            } => {
                write!(f, "if {condition} {{ ... }}")?;
                if else_branch.is_some() {
                    f.write_str(" else { ... }")?;
                }
                Ok(())
            }
            StmtKind::While { condition, .. } => write!(f, "while {condition} {{ ... }}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StmtKind {
    Let {
        name: Ident,
        /// Optional written type annotation.
        ty: Option<Type>,
        initializer: Expr,
    },
    Assign {
        target: Ident,
        value: Expr,
    },
    Return(Option<Expr>),
    Expr(Expr),
    If {
        condition: Expr,
        then_branch: Block,
        else_branch: Option<Block>,
    },
    While {
        condition: Expr,
        body: Block,
    },
}

/// A `{ ... }` sequence of statements.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

impl Block {
    pub fn new(stmts: Vec<Stmt>, span: Span) -> Self {
        Block { stmts, span }
    }
}

/// A function parameter: `name: Type`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: Ident,
    pub ty: Type,
    pub span: Span,
}

/// A contract clause attached to the function, in source order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContractKind {
    /// Precondition, evaluated on entry over the parameters.
    Requires,
    /// Postcondition. The reserved name `result` refers to the return value.
    Ensures,
}

impl ContractKind {
    pub fn keyword(&self) -> &'static str {
        match self {
            ContractKind::Requires => "requires",
            ContractKind::Ensures => "ensures",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contract {
    pub kind: ContractKind,
    pub predicate: Expr,
    pub span: Span,
}

/// A complete function declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnDecl {
    pub name: Ident,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub contracts: Vec<Contract>,
    pub body: Block,
    pub span: Span,
}

impl FnDecl {
    pub fn requires(&self) -> impl Iterator<Item = &Contract> {
        self.contracts
            .iter()
            .filter(|c| c.kind == ContractKind::Requires)
    }

    pub fn ensures(&self) -> impl Iterator<Item = &Contract> {
        self.contracts
            .iter()
            .filter(|c| c.kind == ContractKind::Ensures)
    }

    /// True when a parameter named `name` is move-only (moved on use).
    pub fn param_is_move_only(&self, name: &str) -> bool {
        self.params
            .iter()
            .any(|p| p.name.name == name && p.ty.is_move_only())
    }
}

impl fmt::Display for FnDecl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "fn {}(", self.name.name)?;
        for (idx, param) in self.params.iter().enumerate() {
            if idx > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{}: {}", param.name.name, param.ty)?;
        }
        write!(f, ") -> {}", self.return_type)?;
        for contract in &self.contracts {
            write!(
                f,
                "\n    {} {}",
                contract.kind.keyword(),
                contract.predicate
            )?;
        }
        f.write_str(" { ... }")
    }
}

/// A parsed source file.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Program {
    pub functions: Vec<FnDecl>,
    pub span: Span,
}

impl Program {
    pub fn function(&self, name: &str) -> Option<&FnDecl> {
        self.functions.iter().find(|f| f.name.name == name)
    }

    /// The entry point, if declared.
    pub fn main_function(&self) -> Option<&FnDecl> {
        self.function("main")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp(start: u32, end: u32) -> Span {
        Span::new(start, end)
    }

    #[test]
    fn copy_and_move_classification() {
        assert!(Type::Int.is_copy());
        assert!(Type::Bool.is_copy());
        assert!(!Type::Array(Box::new(Type::Int)).is_copy());
        assert!(Type::Array(Box::new(Type::Int)).is_move_only());

        // Refinements do not change the ownership behaviour of the base type.
        let refined = Type::Refined(Box::new(RefinedType {
            binder: Ident::new("x", sp(0, 1)),
            base: Type::Int,
            predicate: Expr::binary(
                BinOp::Gt,
                Expr::var("x", sp(0, 1)),
                Expr::int(0, sp(0, 1)),
                sp(0, 1),
            ),
            span: sp(0, 1),
        }));
        assert!(refined.is_copy());
        assert_eq!(refined.base(), &Type::Int);

        let refined_array = Type::Refined(Box::new(RefinedType {
            binder: Ident::new("a", sp(0, 1)),
            base: Type::Array(Box::new(Type::Int)),
            predicate: Expr::bool(true, sp(0, 1)),
            span: sp(0, 1),
        }));
        assert!(refined_array.is_move_only());
    }

    #[test]
    fn refinements_are_listed_outermost_first() {
        let inner = Type::Refined(Box::new(RefinedType {
            binder: Ident::new("x", sp(0, 1)),
            base: Type::Int,
            predicate: Expr::bool(true, sp(0, 1)),
            span: sp(0, 1),
        }));
        let outer = Type::Refined(Box::new(RefinedType {
            binder: Ident::new("y", sp(0, 1)),
            base: inner,
            predicate: Expr::bool(true, sp(0, 1)),
            span: sp(0, 1),
        }));
        let names: Vec<&str> = outer
            .refinements()
            .iter()
            .map(|r| r.binder.name.as_str())
            .collect();
        assert_eq!(names, vec!["y", "x"]);
    }

    #[test]
    fn type_display_matches_surface_syntax() {
        assert_eq!(Type::Int.to_string(), "Int");
        assert_eq!(Type::Array(Box::new(Type::Bool)).to_string(), "Array<Bool>");
        let refined = Type::Refined(Box::new(RefinedType {
            binder: Ident::new("i", sp(0, 1)),
            base: Type::Int,
            predicate: Expr::binary(
                BinOp::Ge,
                Expr::var("i", sp(0, 1)),
                Expr::int(0, sp(0, 1)),
                sp(0, 1),
            ),
            span: sp(0, 1),
        }));
        assert_eq!(refined.to_string(), "{ i: Int | (i >= 0) }");
    }

    #[test]
    fn expression_display_is_fully_parenthesized() {
        // 1 + 2 * 3, built explicitly.
        let mul = Expr::binary(
            BinOp::Mul,
            Expr::int(2, sp(0, 1)),
            Expr::int(3, sp(0, 1)),
            sp(0, 1),
        );
        let add = Expr::binary(BinOp::Add, Expr::int(1, sp(0, 1)), mul, sp(0, 1));
        assert_eq!(add.to_string(), "(1 + (2 * 3))");
    }

    #[test]
    fn walk_visits_every_node_parents_first() {
        let expr = Expr::binary(
            BinOp::Add,
            Expr::var("a", sp(0, 1)),
            Expr::new(
                ExprKind::Index {
                    array: Box::new(Expr::var("arr", sp(0, 1))),
                    index: Box::new(Expr::int(3, sp(0, 1))),
                },
                sp(0, 1),
            ),
            sp(0, 1),
        );
        let mut seen = Vec::new();
        expr.walk(&mut |e| seen.push(format!("{e}")));
        assert_eq!(seen, vec!["(a + arr[3])", "a", "arr[3]", "arr", "3"]);
    }

    #[test]
    fn contracts_are_filtered_by_kind() {
        let span = sp(0, 1);
        let decl = FnDecl {
            name: Ident::new("f", span),
            params: vec![Param {
                name: Ident::new("x", span),
                ty: Type::Int,
                span,
            }],
            return_type: Type::Int,
            contracts: vec![
                Contract {
                    kind: ContractKind::Requires,
                    predicate: Expr::bool(true, span),
                    span,
                },
                Contract {
                    kind: ContractKind::Ensures,
                    predicate: Expr::bool(false, span),
                    span,
                },
                Contract {
                    kind: ContractKind::Requires,
                    predicate: Expr::bool(true, span),
                    span,
                },
            ],
            body: Block::default(),
            span,
        };
        assert_eq!(decl.requires().count(), 2);
        assert_eq!(decl.ensures().count(), 1);
        assert_eq!(decl.requires().next().unwrap().kind.keyword(), "requires");
        // The rendered summary mentions the contract keywords.
        let shown = decl.to_string();
        assert!(shown.contains("requires true"), "{shown}");
        assert!(shown.contains("ensures false"), "{shown}");
    }

    #[test]
    fn statement_display_covers_let_assign_return_and_blocks() {
        let span = sp(0, 1);
        let annotated = Stmt::new(
            StmtKind::Let {
                name: Ident::new("x", span),
                ty: Some(Type::Int),
                initializer: Expr::int(1, span),
            },
            span,
        );
        assert_eq!(annotated.to_string(), "let x: Int = 1;");

        let inferred = Stmt::new(
            StmtKind::Let {
                name: Ident::new("y", span),
                ty: None,
                initializer: Expr::bool(true, span),
            },
            span,
        );
        assert_eq!(inferred.to_string(), "let y = true;");

        let empty_return = Stmt::new(StmtKind::Return(None), span);
        assert_eq!(empty_return.to_string(), "return;");

        let if_stmt = Stmt::new(
            StmtKind::If {
                condition: Expr::var("c", span),
                then_branch: Block::default(),
                else_branch: Some(Block::default()),
            },
            span,
        );
        assert_eq!(if_stmt.to_string(), "if c { ... } else { ... }");
    }

    #[test]
    fn operator_helpers_classify_correctly() {
        assert!(BinOp::Div.needs_nonzero_divisor());
        assert!(BinOp::Rem.needs_nonzero_divisor());
        assert!(!BinOp::Add.needs_nonzero_divisor());
        assert!(BinOp::Le.is_comparison());
        assert!(!BinOp::And.is_comparison());
        assert!(BinOp::Mul.is_arithmetic());
    }

    #[test]
    fn program_lookup_helpers() {
        let f = FnDecl {
            name: Ident::new("main", sp(0, 1)),
            params: vec![Param {
                name: Ident::new("arr", sp(0, 1)),
                ty: Type::Array(Box::new(Type::Int)),
                span: sp(0, 1),
            }],
            return_type: Type::Int,
            contracts: Vec::new(),
            body: Block::default(),
            span: sp(0, 1),
        };
        let program = Program {
            functions: vec![f],
            span: sp(0, 1),
        };
        assert!(program.main_function().is_some());
        assert!(program.function("nope").is_none());
        assert!(program
            .main_function()
            .expect("main")
            .param_is_move_only("arr"));
        assert!(!program
            .main_function()
            .expect("main")
            .param_is_move_only("other"));
    }
}
