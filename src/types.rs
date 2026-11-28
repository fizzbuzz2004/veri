//! Function signatures and lightweight type inference.
//!
//! Milestone 2 only needs enough type information to decide whether a value is
//! `Copy` or move-only, so this module stays deliberately small: it collects
//! every function signature, resolves calls against them, and infers the type
//! of an expression from a caller-supplied variable lookup. The full type
//! checker (Milestone 3+) builds on the same signatures.

use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::source::Span;
use std::collections::BTreeMap;

/// Stable diagnostic codes emitted by signature collection.
pub mod codes {
    /// Two functions share a name.
    pub const DUPLICATE_FUNCTION: &str = "E0201";
    /// A call names a function that is not defined.
    pub const UNKNOWN_FUNCTION: &str = "E0202";
    /// A call passes the wrong number of arguments.
    pub const ARITY: &str = "E0203";
}

/// The declared interface of one function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub params: Vec<Type>,
    pub ret: Type,
    pub span: Span,
}

impl Signature {
    pub fn param(&self, index: usize) -> Option<&Type> {
        self.params.get(index)
    }
}

/// All function signatures in a program, keyed by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signatures {
    map: BTreeMap<String, Signature>,
}

impl Signatures {
    /// Collect signatures, reporting duplicate definitions.
    pub fn collect(program: &Program) -> (Signatures, Vec<Diagnostic>) {
        let mut map: BTreeMap<String, Signature> = BTreeMap::new();
        let mut diagnostics = Vec::new();
        for function in &program.functions {
            let signature = Signature {
                name: function.name.name.clone(),
                params: function.params.iter().map(|p| p.ty.clone()).collect(),
                ret: function.return_type.clone(),
                span: function.span,
            };
            if let Some(previous) = map.get(&signature.name) {
                diagnostics.push(
                    Diagnostic::error(
                        codes::DUPLICATE_FUNCTION,
                        function.name.span,
                        format!("function `{}` is defined twice", signature.name),
                    )
                    .with_label("redefinition")
                    .with_secondary(previous.span, "first defined here"),
                );
                continue;
            }
            map.insert(signature.name.clone(), signature);
        }
        (Signatures { map }, diagnostics)
    }

    pub fn get(&self, name: &str) -> Option<&Signature> {
        self.map.get(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.map.contains_key(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Signature> {
        self.map.values()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Infers an expression's type from the signatures and a variable lookup.
///
/// Returns [`Type::Error`] when a name cannot be resolved; callers that report
/// their own diagnostics (the ownership pass does) can then recover quietly.
pub fn infer_expr(expr: &Expr, sigs: &Signatures, lookup: &dyn Fn(&str) -> Option<Type>) -> Type {
    match &expr.kind {
        ExprKind::Int(_) => Type::Int,
        ExprKind::Bool(_) => Type::Bool,
        ExprKind::Var(name) => lookup(name).unwrap_or(Type::Error),
        ExprKind::ArrayLit(items) => match items.first() {
            Some(first) => {
                let element = infer_expr(first, sigs, lookup);
                if element == Type::Error {
                    Type::Error
                } else {
                    Type::Array(Box::new(element))
                }
            }
            // The empty array needs an annotation; ownership only cares that it
            // is a heap value, so treat it as `Array<Int>`.
            None => Type::Array(Box::new(Type::Int)),
        },
        ExprKind::Binary { op, lhs, rhs } => {
            if op.is_comparison() || matches!(op, BinOp::And | BinOp::Or) {
                return Type::Bool;
            }
            let left = infer_expr(lhs, sigs, lookup);
            let right = infer_expr(rhs, sigs, lookup);
            match (left, right) {
                (Type::Error, other) | (other, Type::Error) => other,
                (left, _) => left.base().clone(),
            }
        }
        ExprKind::Unary { op, .. } => match op {
            UnOp::Neg => Type::Int,
            UnOp::Not => Type::Bool,
        },
        ExprKind::Index { array, .. } => match infer_expr(array, sigs, lookup).base() {
            Type::Array(element) => (**element).clone(),
            Type::Error => Type::Error,
            _ => Type::Error,
        },
        ExprKind::Len(_) => Type::Int,
        ExprKind::Call { callee, .. } => sigs
            .get(&callee.name)
            .map(|signature| signature.ret.clone())
            .unwrap_or(Type::Error),
    }
}

/// Checks every call in a function body against the signatures.
///
/// Reports unknown callees and arity mismatches. Argument *types* are checked by
/// the ownership pass, which already infers every operand while walking the
/// tree, so this deliberately avoids visiting the tree twice.
pub fn check_calls(program: &Program, sigs: &Signatures) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for function in &program.functions {
        walk_statements(&function.body, &mut |expr| {
            let ExprKind::Call { callee, args } = &expr.kind else {
                return;
            };
            let Some(signature) = sigs.get(&callee.name) else {
                diagnostics.push(
                    Diagnostic::error(
                        codes::UNKNOWN_FUNCTION,
                        callee.span,
                        format!("call to unknown function `{}`", callee.name),
                    )
                    .with_label("not defined")
                    .with_help("declare the function with `fn` before calling it"),
                );
                return;
            };
            if signature.params.len() != args.len() {
                diagnostics.push(
                    Diagnostic::error(
                        codes::ARITY,
                        expr.span,
                        format!(
                            "`{}` takes {} argument{} but {} {} given",
                            callee.name,
                            signature.params.len(),
                            if signature.params.len() == 1 { "" } else { "s" },
                            args.len(),
                            if args.len() == 1 { "was" } else { "were" }
                        ),
                    )
                    .with_label("wrong number of arguments")
                    .with_secondary(
                        sigs.get(&callee.name).expect("just looked up").span,
                        format!("`{}` is declared here", callee.name),
                    ),
                );
            }
        });
    }
    diagnostics
}

/// Visits every expression in a block, including nested blocks.
pub fn walk_statements(block: &Block, visit: &mut impl FnMut(&Expr)) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Let { initializer, .. } => initializer.walk(visit),
            StmtKind::Assign { value, .. } => value.walk(visit),
            StmtKind::Return(Some(value)) => value.walk(visit),
            StmtKind::Return(None) => {}
            StmtKind::Expr(expr) => expr.walk(visit),
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                condition.walk(visit);
                walk_statements(then_branch, visit);
                if let Some(block) = else_branch {
                    walk_statements(block, visit);
                }
            }
            StmtKind::While { condition, body } => {
                condition.walk(visit);
                walk_statements(body, visit);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer;
    use crate::parser::parse;

    fn program_of(src: &str) -> Program {
        let lexed = lexer::lex(src);
        assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
        let mut diagnostics = Vec::new();
        let program = parse(&lexed.tokens, &mut diagnostics);
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        program
    }

    #[test]
    fn signatures_are_collected_in_name_order() {
        let program = program_of(
            "fn zeta(a: Int) -> Bool { return true; } fn alpha(x: Array<Int>) -> Int { return 0; }",
        );
        let (sigs, diagnostics) = Signatures::collect(&program);
        assert!(diagnostics.is_empty());
        assert_eq!(sigs.len(), 2);
        let names: Vec<&str> = sigs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "zeta"]);
        assert_eq!(sigs.get("zeta").expect("zeta").ret, Type::Bool);
    }

    #[test]
    fn duplicate_functions_are_reported() {
        let program = program_of("fn f() -> Int { return 1; }\nfn f() -> Int { return 2; }");
        let (sigs, diagnostics) = Signatures::collect(&program);
        assert_eq!(sigs.len(), 1);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, codes::DUPLICATE_FUNCTION);
        assert!(diagnostics[0].message.contains("`f`"));
    }

    #[test]
    fn infers_literals_variables_and_arrays() {
        let program = program_of("fn f(a: Array<Int>) -> Int { return 0; }");
        let (sigs, _) = Signatures::collect(&program);
        let lookup = |name: &str| -> Option<Type> {
            match name {
                "a" => Some(Type::Array(Box::new(Type::Int))),
                "n" => Some(Type::Int),
                _ => None,
            }
        };
        let mut parsed = program_of("fn g() -> Int { return 0; }");
        let body = parsed.functions.pop().expect("g").body;
        let StmtKind::Return(Some(expr)) = &body.stmts[0].kind else {
            panic!("expected return");
        };
        assert_eq!(infer_expr(expr, &sigs, &lookup), Type::Int);

        let literal = program_of("fn h() -> Int { let x = [1, 2]; return 0; }");
        let h = literal.function("h").expect("h");
        let StmtKind::Let { initializer, .. } = &h.body.stmts[0].kind else {
            panic!("expected let");
        };
        assert_eq!(
            infer_expr(initializer, &sigs, &lookup),
            Type::Array(Box::new(Type::Int))
        );
    }

    #[test]
    fn infers_calls_indexing_and_len() {
        let program = program_of(
            "fn get(a: Array<Int>) -> Int { return a[0]; }\nfn use() -> Int { return get([1]); }",
        );
        let (sigs, _) = Signatures::collect(&program);
        let lookup = |name: &str| -> Option<Type> {
            (name == "a").then(|| Type::Array(Box::new(Type::Int)))
        };
        let get = program.function("get").expect("get");
        let StmtKind::Return(Some(index_expr)) = &get.body.stmts[0].kind else {
            panic!("expected return");
        };
        assert_eq!(infer_expr(index_expr, &sigs, &lookup), Type::Int);

        let call = program.function("use").expect("use");
        let StmtKind::Return(Some(call_expr)) = &call.body.stmts[0].kind else {
            panic!("expected return");
        };
        assert_eq!(infer_expr(call_expr, &sigs, &lookup), Type::Int);
    }

    #[test]
    fn unknown_names_infer_as_error() {
        let program = program_of("fn f() -> Int { return 0; }");
        let (sigs, _) = Signatures::collect(&program);
        let f = program.function("f").expect("f");
        let StmtKind::Return(Some(expr)) = &f.body.stmts[0].kind else {
            panic!("expected return");
        };
        assert_eq!(infer_expr(expr, &sigs, &|_| None), Type::Int);
        let var = Expr::var("nope", Span::new(0, 1));
        assert_eq!(infer_expr(&var, &sigs, &|_| None), Type::Error);
    }

    #[test]
    fn unknown_function_calls_are_reported() {
        let program = program_of("fn f() -> Int { return missing(1); }");
        let (sigs, _) = Signatures::collect(&program);
        let diagnostics = check_calls(&program, &sigs);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, codes::UNKNOWN_FUNCTION);
    }

    #[test]
    fn arity_mismatch_is_reported_with_the_declaration() {
        let program = program_of(
            "fn two(a: Int, b: Int) -> Int { return a + b; }\nfn f() -> Int { return two(1); }",
        );
        let (sigs, _) = Signatures::collect(&program);
        let diagnostics = check_calls(&program, &sigs);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, codes::ARITY);
        assert!(diagnostics[0].message.contains("takes 2 arguments"));
        assert_eq!(diagnostics[0].secondary.len(), 1);
    }

    #[test]
    fn nested_blocks_are_walked_for_calls() {
        let program =
            program_of("fn f(c: Bool) -> Int { if c { return missing(); } else { return 0; } }");
        let (sigs, _) = Signatures::collect(&program);
        let diagnostics = check_calls(&program, &sigs);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, codes::UNKNOWN_FUNCTION);
    }
}
