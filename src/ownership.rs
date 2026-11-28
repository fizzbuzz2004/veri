//! The linear ownership / move checker.
//!
//! Veri has two ownership classes:
//!
//! * **Copy** — `Int`, `Bool` and refinements of them. Every use clones the
//!   value, so a variable stays usable for ever.
//! * **Move** — anything heap allocated (`Array<T>` and refinements of it).
//!   Reading such a variable *moves* it: the variable becomes
//!   [`VariableState::Moved`] and any later read is an error.
//!
//! The pass walks each function body once, tracking a [`Scope`] stack of
//! variable states. Control flow is handled by snapshotting the state, checking
//! each branch from the same starting point, and then **joining** the results:
//!
//! * `if`/`else` — a variable is only usable afterwards if it is usable on
//!   *every* path that reaches the merge point. Branches that always `return`
//!   do not constrain the join, which keeps `if c { return a; } use(a)` legal
//!   when `c` is false.
//! * `while` — the body may run zero times, so the state after the loop is the
//!   join of "loop never runs" and "loop runs once".
//!
//! A variable that exists in one branch only is scoped to that branch, so it is
//! not visible after the merge.
//!
//! Diagnostics are reported at the *use* that is invalid, with a secondary
//! label on the move that caused it.

use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::source::Span;
use crate::types::Signatures;
use std::collections::BTreeMap;

/// Stable diagnostic codes emitted by the ownership pass.
pub mod codes {
    /// A move-only value was read after it was moved.
    pub const USE_AFTER_MOVE: &str = "E0301";
    /// A variable was read before it was assigned.
    pub const UNINITIALIZED_USE: &str = "E0302";
    /// A variable was declared twice in the same scope.
    pub const DUPLICATE_BINDING: &str = "E0303";
    /// A move-only value was used twice in one expression.
    pub const DOUBLE_MOVE: &str = "E0304";
    /// A call argument has the wrong type.
    pub const ARGUMENT_TYPE: &str = "E0305";
    /// A `let` annotation does not match the initializer.
    pub const BINDING_TYPE: &str = "E0306";
    /// A function returns a value of the wrong type.
    pub const RETURN_TYPE: &str = "E0307";
    /// A variable is assigned a value of the wrong type.
    pub const ASSIGNMENT_TYPE: &str = "E0308";
    /// A condition or operator operand has the wrong type.
    pub const OPERAND_TYPE: &str = "E0309";
}

/// Ownership class of a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Copied on every use.
    Copy,
    /// Moved on every use.
    Move,
}

impl Class {
    pub fn of(ty: &Type) -> Class {
        if ty.is_copy() {
            Class::Copy
        } else {
            Class::Move
        }
    }
}

/// The state of a local binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariableState {
    /// Declared but not yet given a value. Veri's only such binding is a
    /// function parameter before initialisation, which never happens, so this
    /// state exists to make "declare then assign" explicit for future work.
    Uninitialized,
    /// Usable. `span` is where the binding came from, for diagnostics.
    Initialized { ty: Type, span: Span },
    /// The heap value has been moved out of this binding.
    Moved { ty: Type, moved_at: Span },
}

impl VariableState {
    pub fn ty(&self) -> Option<&Type> {
        match self {
            VariableState::Uninitialized => None,
            VariableState::Initialized { ty, .. } | VariableState::Moved { ty, .. } => Some(ty),
        }
    }

    pub fn is_usable(&self) -> bool {
        matches!(self, VariableState::Initialized { .. })
    }
}

/// One lexical scope. Parameters share the outermost scope with the body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    bindings: BTreeMap<String, VariableState>,
}

impl Scope {
    pub fn get(&self, name: &str) -> Option<&VariableState> {
        self.bindings.get(name)
    }

    pub fn insert(&mut self, name: impl Into<String>, state: VariableState) {
        self.bindings.insert(name.into(), state);
    }

    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &VariableState)> {
        self.bindings.iter()
    }
}

/// A full local environment: a stack of scopes, outermost first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environment {
    scopes: Vec<Scope>,
}

impl Environment {
    pub fn new() -> Self {
        Environment {
            scopes: vec![Scope::default()],
        }
    }

    pub fn depth(&self) -> usize {
        self.scopes.len()
    }

    pub fn push_scope(&mut self) {
        self.scopes.push(Scope::default());
    }

    pub fn pop_scope(&mut self) {
        // The outermost scope owns the parameters and is never popped.
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    /// Declares `name` in the innermost scope, returning false when it shadows
    /// an existing binding in the same scope.
    pub fn declare(&mut self, name: impl Into<String>, state: VariableState) -> bool {
        let scope = self.scopes.last_mut().expect("at least one scope");
        let name = name.into();
        if scope.bindings.contains_key(&name) {
            return false;
        }
        scope.bindings.insert(name, state);
        true
    }

    /// Looks a name up in the innermost scope only. Declarations use this so
    /// that shadowing an outer binding is allowed.
    pub fn lookup_current_scope(&self, name: &str) -> Option<&VariableState> {
        self.scopes.last().and_then(|scope| scope.get(name))
    }

    /// Looks a name up, innermost scope first.
    pub fn lookup(&self, name: &str) -> Option<&VariableState> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    /// Mutable access to an existing binding, innermost scope first.
    pub fn lookup_mut(&mut self, name: &str) -> Option<&mut VariableState> {
        self.scopes
            .iter_mut()
            .rev()
            .find_map(|scope| scope.bindings.get_mut(name))
    }

    /// Snapshot for branch analysis.
    pub fn snapshot(&self) -> Environment {
        self.clone()
    }

    /// Join two environments produced from the same starting point.
    ///
    /// `then_env` and `else_env` must have identical scope structure. A binding
    /// is usable afterwards only if it is usable in both; if either side moved
    /// it, the merged state is `Moved` (recording the other side's move).
    pub fn join(&self, then_env: &Environment, else_env: &Environment) -> Environment {
        let mut merged = Environment {
            scopes: Vec::with_capacity(self.scopes.len()),
        };
        for (index, base_scope) in self.scopes.iter().enumerate() {
            let mut scope = Scope::default();
            for (name, base_state) in base_scope.iter() {
                let then_state = then_env
                    .scopes
                    .get(index)
                    .and_then(|s| s.get(name))
                    .unwrap_or(base_state);
                let else_state = else_env
                    .scopes
                    .get(index)
                    .and_then(|s| s.get(name))
                    .unwrap_or(base_state);
                scope.insert(name.clone(), merge_states(then_state, else_state));
            }
            merged.scopes.push(scope);
        }
        merged
    }

    /// Names that are usable here, for contract/`ensures` checking.
    pub fn usable_bindings(&self) -> Vec<(String, Type)> {
        self.scopes
            .iter()
            .flat_map(|scope| scope.iter())
            .filter_map(|(name, state)| match state {
                VariableState::Initialized { ty, .. } => Some((name.clone(), ty.clone())),
                _ => None,
            })
            .collect()
    }
}

fn merge_states(a: &VariableState, b: &VariableState) -> VariableState {
    match (a, b) {
        (VariableState::Moved { ty, moved_at }, _) => VariableState::Moved {
            ty: ty.clone(),
            moved_at: *moved_at,
        },
        (_, VariableState::Moved { ty, moved_at }) => VariableState::Moved {
            ty: ty.clone(),
            moved_at: *moved_at,
        },
        (VariableState::Initialized { ty, span }, VariableState::Initialized { .. }) => {
            VariableState::Initialized {
                ty: ty.clone(),
                span: *span,
            }
        }
        (VariableState::Uninitialized, other) | (other, VariableState::Uninitialized) => {
            other.clone()
        }
    }
}

/// Result of checking a whole program.
#[derive(Clone, Debug, Default)]
pub struct OwnershipReport {
    pub diagnostics: Vec<Diagnostic>,
}

impl OwnershipReport {
    pub fn is_ok(&self) -> bool {
        self.diagnostics.is_empty()
    }

    pub fn len(&self) -> usize {
        self.diagnostics.len()
    }

    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }
}

/// Check ownership, moves and basic types for every function in `program`.
pub fn check(program: &Program, sigs: &Signatures) -> OwnershipReport {
    let mut diagnostics = Vec::new();
    for function in &program.functions {
        let mut checker = FnChecker {
            sigs,
            function,
            diagnostics: &mut diagnostics,
        };
        checker.run();
    }
    OwnershipReport { diagnostics }
}

struct FnChecker<'a, 'd> {
    sigs: &'a Signatures,
    function: &'a FnDecl,
    diagnostics: &'d mut Vec<Diagnostic>,
}

/// Whether control can continue past a statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    /// Execution continues with the next statement.
    Next,
    /// Every path through this statement leaves the function.
    Terminal,
}

impl<'a, 'd> FnChecker<'a, 'd> {
    fn error(&mut self, diagnostic: Diagnostic) {
        self.diagnostics.push(diagnostic);
    }

    fn run(&mut self) {
        let mut env = Environment::new();
        for param in &self.function.params {
            env.declare(
                param.name.name.clone(),
                VariableState::Initialized {
                    ty: param.ty.clone(),
                    span: param.name.span,
                },
            );
        }

        // Contracts are pure: checking them must not consume a move-only
        // parameter, so they run against a snapshot of the entry environment.
        let result_type = self.function.return_type.clone();
        for contract in &self.function.contracts {
            // Each clause starts from the entry state: contracts are pure and
            // may each read a move-only parameter without consuming it.
            let mut contract_env = env.snapshot();
            let ty = match contract.kind {
                ContractKind::Requires => {
                    self.check_expr(&contract.predicate, &mut contract_env, &[])
                }
                // `ensures` may mention `result`, which has the declared
                // return type. It is a placeholder, not a local binding.
                ContractKind::Ensures => self.check_expr(
                    &contract.predicate,
                    &mut contract_env,
                    std::slice::from_ref(&result_type),
                ),
            };
            if let Some(actual) = ty {
                if actual != Type::Bool {
                    self.error(
                        Diagnostic::error(
                            codes::OPERAND_TYPE,
                            contract.predicate.span,
                            format!(
                                "`{}` must be a `Bool`, found `{actual}`",
                                contract.kind.keyword()
                            ),
                        )
                        .with_label("not a boolean"),
                    );
                }
            }
        }

        let flow = self.check_block(&self.function.body, &mut env, true);
        if flow == Flow::Next {
            let span = self.function.body.span;
            self.error(
                Diagnostic::error(
                    codes::RETURN_TYPE,
                    span,
                    format!(
                        "`{}` can reach its end without returning `{}`",
                        self.function.name.name, self.function.return_type
                    ),
                )
                .with_label("control reaches the end of the function here")
                .with_help("add a `return` on every path"),
            );
        }
    }

    /// Checks a block. `own_scope` is false only for the function body, whose
    /// statements share the parameter scope.
    fn check_block(&mut self, block: &Block, env: &mut Environment, own_scope: bool) -> Flow {
        if own_scope {
            env.push_scope();
        }
        let mut flow = Flow::Next;
        for stmt in &block.stmts {
            if flow == Flow::Terminal {
                // Unreachable code is still checked for errors, but must not
                // change the live environment.
                let mut scratch = env.snapshot();
                self.check_stmt(stmt, &mut scratch);
                continue;
            }
            flow = self.check_stmt(stmt, env);
        }
        if own_scope {
            env.pop_scope();
        }
        flow
    }

    fn check_stmt(&mut self, stmt: &Stmt, env: &mut Environment) -> Flow {
        match &stmt.kind {
            StmtKind::Let {
                name,
                ty,
                initializer,
            } => {
                self.check_let(name, ty.as_ref(), initializer, env);
                Flow::Next
            }
            StmtKind::Assign { target, value } => {
                self.check_assign(target, value, env);
                Flow::Next
            }
            StmtKind::Return(value) => {
                if let Some(expr) = value {
                    if let Some(actual) = self.check_expr(expr, env, &[]) {
                        let expected = self.function.return_type.clone();
                        if actual != Type::Error && actual.base() != expected.base() {
                            self.error(
                                Diagnostic::error(
                                    codes::RETURN_TYPE,
                                    expr.span,
                                    format!(
                                        "`{}` returns `{expected}`, but this is `{actual}`",
                                        self.function.name.name
                                    ),
                                )
                                .with_label(format!("this is `{actual}`")),
                            );
                        }
                    }
                } else {
                    // Veri has no unit type, so every function returns a value.
                    self.error(
                        Diagnostic::error(
                            codes::RETURN_TYPE,
                            stmt.span,
                            "`return` without a value in a function that returns a value",
                        )
                        .with_label("missing return value"),
                    );
                }
                Flow::Terminal
            }
            StmtKind::Expr(expr) => {
                self.check_expr(expr, env, &[]);
                Flow::Next
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => self.check_if(condition, then_branch, else_branch.as_ref(), env),
            StmtKind::While { condition, body } => self.check_while(condition, body, env),
        }
    }

    fn check_let(
        &mut self,
        name: &Ident,
        annotation: Option<&Type>,
        initializer: &Expr,
        env: &mut Environment,
    ) -> Option<Type> {
        let inferred = self.check_expr(initializer, env, &[]);
        let declared = match annotation {
            Some(annotated) => {
                if let Some(actual) = &inferred {
                    if actual.base() != annotated.base() {
                        self.error(
                            Diagnostic::error(
                                codes::BINDING_TYPE,
                                initializer.span,
                                format!("cannot bind `{actual}` to `{}`", name.name),
                            )
                            .with_label(format!("this is `{actual}`"))
                            .with_secondary(name.span, format!("declared as `{annotated}`")),
                        );
                    }
                }
                annotated.clone()
            }
            None => inferred.clone().unwrap_or(Type::Error),
        };

        if let Some(previous) = env
            .lookup_current_scope(&name.name)
            .map(VariableState::origin_span)
        {
            self.error(
                Diagnostic::error(
                    codes::DUPLICATE_BINDING,
                    name.span,
                    format!("`{}` is already bound in this scope", name.name),
                )
                .with_label("redeclared here")
                .with_secondary(previous, "first bound here")
                .with_help("use `name = value` to assign, or pick another name"),
            );
            return inferred;
        }

        env.declare(
            name.name.clone(),
            VariableState::Initialized {
                ty: declared,
                span: name.span,
            },
        );
        inferred
    }

    fn check_assign(&mut self, target: &Ident, value: &Expr, env: &mut Environment) {
        let value_ty = self.check_expr(value, env, &[]);
        let Some(state) = env.lookup(&target.name).cloned() else {
            self.error(
                Diagnostic::error(
                    codes::UNINITIALIZED_USE,
                    target.span,
                    format!("assignment to undeclared variable `{}`", target.name),
                )
                .with_label("not declared")
                .with_help("declare it first with `let`"),
            );
            return;
        };

        match state {
            // Assigning into a moved or uninitialised binding revives it.
            VariableState::Moved { .. } | VariableState::Uninitialized => {
                let new_ty = value_ty.unwrap_or(Type::Error);
                if let Some(slot) = env.lookup_mut(&target.name) {
                    *slot = VariableState::Initialized {
                        ty: new_ty,
                        span: target.span,
                    };
                }
            }
            VariableState::Initialized { ty: declared, span } => {
                if let Some(actual) = &value_ty {
                    if actual.base() != declared.base() {
                        self.error(
                            Diagnostic::error(
                                codes::ASSIGNMENT_TYPE,
                                value.span,
                                format!(
                                    "cannot assign `{actual}` to `{}` of type `{declared}`",
                                    target.name
                                ),
                            )
                            .with_label(format!("this is `{actual}`"))
                            .with_secondary(span, "declared here"),
                        );
                    }
                }
                if let Some(slot) = env.lookup_mut(&target.name) {
                    *slot = VariableState::Initialized { ty: declared, span };
                }
            }
        }
    }

    fn check_if(
        &mut self,
        condition: &Expr,
        then_branch: &Block,
        else_branch: Option<&Block>,
        env: &mut Environment,
    ) -> Flow {
        let cond_ty = self.check_expr(condition, env, &[]);
        if let Some(actual) = cond_ty {
            if actual != Type::Bool {
                self.error(
                    Diagnostic::error(
                        codes::OPERAND_TYPE,
                        condition.span,
                        format!("`if` condition must be `Bool`, found `{actual}`"),
                    )
                    .with_label("not a boolean"),
                );
            }
        }

        let base = env.snapshot();
        let mut then_env = base.clone();
        let then_flow = self.check_block(then_branch, &mut then_env, true);

        let (else_env, else_flow) = match else_branch {
            Some(block) => {
                let mut else_env = base.clone();
                let flow = self.check_block(block, &mut else_env, true);
                (else_env, flow)
            }
            None => (base.clone(), Flow::Next),
        };

        match (then_flow, else_flow) {
            (Flow::Terminal, Flow::Terminal) => {
                *env = base;
                Flow::Terminal
            }
            (Flow::Terminal, Flow::Next) => {
                *env = else_env;
                Flow::Next
            }
            (Flow::Next, Flow::Terminal) => {
                *env = then_env;
                Flow::Next
            }
            (Flow::Next, Flow::Next) => {
                *env = Environment::join(&base, &then_env, &else_env);
                Flow::Next
            }
        }
    }

    fn check_while(&mut self, condition: &Expr, body: &Block, env: &mut Environment) -> Flow {
        let cond_ty = self.check_expr(condition, env, &[]);
        if let Some(actual) = cond_ty {
            if actual != Type::Bool {
                self.error(
                    Diagnostic::error(
                        codes::OPERAND_TYPE,
                        condition.span,
                        format!("`while` condition must be `Bool`, found `{actual}`"),
                    )
                    .with_label("not a boolean"),
                );
            }
        }

        let base = env.snapshot();
        let mut body_env = base.clone();
        let body_flow = self.check_block(body, &mut body_env, true);

        if body_flow == Flow::Next {
            // A second iteration can move something the first one only read.
            let mut second = body_env.clone();
            self.check_block(body, &mut second, true);
            *env = Environment::join(&base, &base, &second);
        } else {
            // The body always returns, so the loop can only exit by the
            // condition being false before any iteration.
            *env = base;
        }
        Flow::Next
    }

    /// Checks `expr`, moving the move-only values it consumes.
    ///
    /// `temps` lists the types of reserved placeholders, in order. It is `[]`
    /// outside `ensures`, and `[return type]` inside it for `result`.
    fn check_expr(&mut self, expr: &Expr, env: &mut Environment, temps: &[Type]) -> Option<Type> {
        match &expr.kind {
            ExprKind::Int(_) => Some(Type::Int),
            ExprKind::Bool(_) => Some(Type::Bool),
            ExprKind::Var(name) => {
                if name == "result" {
                    if let Some(ty) = temps.first() {
                        return Some(ty.clone());
                    }
                }
                self.use_variable(name, expr.span, env)
            }
            ExprKind::ArrayLit(items) => {
                let mut element = None;
                for item in items {
                    let ty = self.check_expr(item, env, temps);
                    element = element.or(ty);
                }
                Some(Type::Array(Box::new(element.unwrap_or(Type::Int))))
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let left = self.check_expr(lhs, env, temps);
                let right = self.check_expr(rhs, env, temps);
                let failed = [&left, &right].iter().any(|ty| **ty == Some(Type::Error));
                if !failed && !op.is_comparison() && !matches!(op, BinOp::And | BinOp::Or) {
                    for (expr, ty) in [(lhs, &left), (rhs, &right)] {
                        if let Some(actual) = ty {
                            if actual != &Type::Error && actual.base() != &Type::Int {
                                self.error(
                                    Diagnostic::error(
                                        codes::OPERAND_TYPE,
                                        expr.span,
                                        format!(
                                            "operator `{op}` needs `Int` operands, but this is `{actual}`"
                                        ),
                                    )
                                    .with_label("not an integer"),
                                );
                            }
                        }
                    }
                }
                if op.is_comparison() || matches!(op, BinOp::And | BinOp::Or) {
                    return Some(Type::Bool);
                }
                left.or(right).map(|ty| ty.base().clone())
            }
            ExprKind::Unary { op, operand } => {
                let ty = self.check_expr(operand, env, temps);
                let expected = match op {
                    UnOp::Neg => Type::Int,
                    UnOp::Not => Type::Bool,
                };
                if let Some(actual) = &ty {
                    if *actual != expected && *actual != Type::Error {
                        self.error(
                            Diagnostic::error(
                                codes::OPERAND_TYPE,
                                operand.span,
                                format!(
                                    "unary `{}` needs `{expected}`, found `{actual}`",
                                    op.symbol()
                                ),
                            )
                            .with_label(format!("not `{expected}`")),
                        );
                    }
                }
                Some(expected)
            }
            ExprKind::Index { array, index } => {
                let array_ty = self.check_expr(array, env, temps);
                self.check_expr(index, env, temps);
                let ty = array_ty?;
                match ty.base() {
                    Type::Array(element) => Some((**element).clone()),
                    Type::Error => Some(Type::Error),
                    _ => {
                        self.error(
                            Diagnostic::error(
                                codes::OPERAND_TYPE,
                                array.span,
                                format!("cannot index a value of type `{ty}`"),
                            )
                            .with_label("not an array"),
                        );
                        Some(Type::Error)
                    }
                }
            }
            ExprKind::Len(operand) => {
                if let Some(actual) = self.check_expr(operand, env, temps) {
                    if actual != Type::Error && !matches!(actual.base(), Type::Array(_)) {
                        self.error(
                            Diagnostic::error(
                                codes::OPERAND_TYPE,
                                operand.span,
                                format!("`len` needs an array, found `{actual}`"),
                            )
                            .with_label("not an array"),
                        );
                    }
                }
                Some(Type::Int)
            }
            ExprKind::Call { callee, args } => {
                let arg_types: Vec<Option<Type>> = args
                    .iter()
                    .map(|arg| self.check_expr(arg, env, temps))
                    .collect();
                let Some(signature) = self.sigs.get(&callee.name) else {
                    // Reported once by `types::check_calls`.
                    return Some(Type::Error);
                };
                if signature.params.len() == args.len() {
                    for (index, (arg, expected)) in args.iter().zip(&signature.params).enumerate() {
                        if let Some(Some(actual)) =
                            arg_types.get(index).filter(|ty| **ty != Some(Type::Error))
                        {
                            if actual.base() != expected.base() {
                                self.error(
                                    Diagnostic::error(
                                        codes::ARGUMENT_TYPE,
                                        arg.span,
                                        format!(
                                            "argument {} of `{}` has type `{actual}`, expected `{expected}`",
                                            index + 1,
                                            callee.name
                                        ),
                                    )
                                    .with_label(format!("this is `{actual}`")),
                                );
                            }
                        }
                    }
                }
                Some(signature.ret.clone())
            }
        }
    }

    fn use_variable(&mut self, name: &str, span: Span, env: &mut Environment) -> Option<Type> {
        let Some(state) = env.lookup(name).cloned() else {
            self.error(
                Diagnostic::error(
                    codes::UNINITIALIZED_USE,
                    span,
                    format!("cannot find value `{name}` in this scope"),
                )
                .with_label("not bound")
                .with_help("declare it with `let` before using it"),
            );
            return Some(Type::Error);
        };

        match state {
            VariableState::Uninitialized => {
                self.error(
                    Diagnostic::error(
                        codes::UNINITIALIZED_USE,
                        span,
                        format!("`{name}` is used before it is initialised"),
                    )
                    .with_label("not initialised yet"),
                );
                Some(Type::Error)
            }
            VariableState::Moved { ty, moved_at } => {
                self.error(
                    Diagnostic::error(
                        codes::USE_AFTER_MOVE,
                        span,
                        format!("`{name}` is used after it was moved"),
                    )
                    .with_label("value moved again here")
                    .with_secondary(moved_at, format!("`{name}` was moved here"))
                    .with_note(format!("`{ty}` is not `Copy`, so using it moves the value"))
                    .with_help("bind the value to a new name, or rebuild the array"),
                );
                Some(Type::Error)
            }
            VariableState::Initialized { ty, .. } => {
                if Class::of(&ty) == Class::Move {
                    if let Some(slot) = env.lookup_mut(name) {
                        *slot = VariableState::Moved {
                            ty: ty.clone(),
                            moved_at: span,
                        };
                    }
                }
                Some(ty)
            }
        }
    }
}

impl VariableState {
    /// Where the binding was introduced, for duplicate-binding diagnostics.
    fn origin_span(&self) -> Span {
        match self {
            VariableState::Uninitialized => Span::default(),
            VariableState::Initialized { span, .. } => *span,
            VariableState::Moved { moved_at, .. } => *moved_at,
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
        assert!(lexed.diagnostics.is_empty(), "lex: {:?}", lexed.diagnostics);
        let mut diagnostics = Vec::new();
        let program = parse(&lexed.tokens, &mut diagnostics);
        assert!(diagnostics.is_empty(), "parse: {diagnostics:#?}");
        program
    }

    /// Runs the pass and asserts it is clean.
    fn check_ok(src: &str) {
        let program = program_of(src);
        let (sigs, sig_diagnostics) = Signatures::collect(&program);
        assert!(sig_diagnostics.is_empty(), "{sig_diagnostics:#?}");
        let extra = crate::types::check_calls(&program, &sigs);
        assert!(extra.is_empty(), "call errors: {extra:#?}");
        let report = check(&program, &sigs);
        let messages: Vec<&str> = report
            .diagnostics
            .iter()
            .map(|d| d.message.as_str())
            .collect();
        assert!(report.is_ok(), "unexpected diagnostics: {messages:#?}");
    }

    /// Runs the pass and returns the diagnostics, asserting none are silent.
    fn check_diagnostics(src: &str) -> Vec<Diagnostic> {
        let program = program_of(src);
        let (sigs, _) = Signatures::collect(&program);
        let report = check(&program, &sigs);
        assert!(
            !report.is_empty(),
            "expected at least one diagnostic:\n{src}"
        );
        report.diagnostics
    }

    fn codes_of(diagnostics: &[Diagnostic]) -> Vec<&'static str> {
        diagnostics.iter().map(|d| d.code).collect()
    }

    #[test]
    fn copy_values_stay_usable_after_use() {
        check_ok(
            r#"
fn double(x: Int) -> Int { return x + x; }
fn main() -> Int {
    let n = 21;
    let a = double(n);
    let b = double(n);
    return a + b + n;
}
"#,
        );
    }

    #[test]
    fn bool_and_refined_ints_are_copy() {
        check_ok(
            r#"
fn main() -> Int {
    let flag = true;
    let small: { x: Int | x > 0 } = 1;
    let a = 0;
    if flag {
        a = small;
    } else {
        a = small;
    }
    return a + small;
}
"#,
        );
    }

    #[test]
    fn a_move_only_value_can_be_moved_once() {
        check_ok(
            r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let nums = [1, 2, 3];
    return first(nums);
}
"#,
        );
    }

    #[test]
    fn the_spec_example_is_accepted() {
        let src = include_str!("../examples/spec.veri");
        check_ok(src);
    }

    #[test]
    fn other_examples_are_accepted() {
        check_ok(include_str!("../examples/loops.veri"));
        check_ok(include_str!("../examples/contracts.veri"));
    }

    #[test]
    fn use_after_move_in_the_same_expression_is_rejected() {
        let src = r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let nums = [1, 2, 3];
    return first(nums) + first(nums);
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
        let diag = &diagnostics[0];
        assert!(diag.message.contains("`nums` is used after it was moved"));
        assert_eq!(diag.secondary.len(), 1);
        // Both spans point at the two `nums` arguments, not the calls.
        assert_eq!(diag.primary.slice(src), "nums");
        assert_eq!(diag.secondary[0].0.slice(src), "nums");
        assert!(diag.primary.start > diag.secondary[0].0.start);
    }

    #[test]
    fn use_after_move_across_statements() {
        let src = r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let nums = [1, 2, 3];
    let a = first(nums);
    let b = first(nums);
    return a + b;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
        assert_eq!(diagnostics[0].position(src).split(':').next().unwrap(), "6");
    }

    #[test]
    fn move_into_a_let_then_use_the_original() {
        let src = r#"
fn main() -> Int {
    let nums = [1, 2, 3];
    let other = nums;
    return len(nums);
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
        assert!(diagnostics[0].message.contains("`nums`"));
    }

    #[test]
    fn indexing_moves_the_array_too() {
        let src = r#"
fn main() -> Int {
    let nums = [1, 2, 3];
    let a = nums[0];
    let b = nums[1];
    return a + b;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
        assert!(diagnostics[0].message.contains("`nums` is used after it"));
    }

    #[test]
    fn branching_on_a_bool_keeps_both_branches_safe() {
        check_ok(
            r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let flag = true;
    if flag {
        let nums = [1, 2];
        let a = first(nums);
        let b = a + 1;
        return b;
    } else {
        return 0;
    }
}
"#,
        );
    }

    #[test]
    fn move_in_one_branch_then_use_after_the_join() {
        let src = r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let flag = true;
    let nums = [1, 2, 3];
    if flag {
        let moved = first(nums);
        let again = moved;
    } else {
        let idle = 0;
    }
    return first(nums);
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
        let diag = &diagnostics[0];
        assert!(diag.message.contains("`nums` is used after it was moved"));
        // The reported move is the one in the taken branch.
        assert_eq!(
            crate::source::position(src, diag.secondary[0].0.start).line,
            7
        );
    }

    #[test]
    fn a_branch_that_returns_does_not_constrain_the_join() {
        check_ok(
            r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let flag = true;
    let nums = [1, 2, 3];
    if flag {
        return first(nums);
    }
    return first(nums);
}
"#,
        );
    }

    #[test]
    fn moving_in_both_branches_keeps_the_state_moved() {
        let src = r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let flag = true;
    let nums = [1, 2, 3];
    let x = 0;
    if flag {
        x = first(nums);
    } else {
        x = first(nums);
    }
    return x + first(nums);
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
    }

    #[test]
    fn a_variable_declared_in_one_branch_is_not_visible_after_it() {
        let src = r#"
fn main() -> Int {
    let flag = true;
    if flag {
        let nums = [1, 2, 3];
        let a = 1;
    }
    return len(nums);
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::UNINITIALIZED_USE]);
        assert!(diagnostics[0].message.contains("cannot find value `nums`"));
    }

    #[test]
    fn assigning_to_a_moved_value_revives_it() {
        check_ok(
            r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let nums = [1, 2, 3];
    let a = first(nums);
    nums = [4, 5, 6];
    return a + first(nums);
}
"#,
        );
    }

    #[test]
    fn a_loop_body_that_always_returns_does_not_move_outwards() {
        check_ok(
            r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let nums = [1, 2, 3];
    let i = 0;
    while i > 0 {
        return first(nums);
    }
    return first(nums);
}
"#,
        );
    }

    #[test]
    fn reading_a_move_only_value_twice_in_a_loop_is_rejected() {
        let src = r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    let nums = [1, 2, 3];
    let i = 3;
    let total = 0;
    while i > 0 {
        total = total + first(nums);
        i = i - 1;
    }
    return total;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
        assert!(diagnostics[0]
            .notes
            .iter()
            .any(|n| n.contains("`Array<Int>`")));
    }

    #[test]
    fn duplicate_bindings_are_reported() {
        let src = r#"
fn main() -> Int {
    let x = 1;
    let x = 2;
    return x;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::DUPLICATE_BINDING]);
        assert_eq!(diagnostics[0].secondary.len(), 1);
    }

    #[test]
    fn shadowing_in_a_nested_block_is_allowed() {
        check_ok(
            r#"
fn main() -> Int {
    let x = 1;
    if true {
        let x = 2;
        let y = x + 1;
    }
    return x;
}
"#,
        );
    }

    #[test]
    fn unknown_variables_and_assignment_targets_are_reported() {
        let src = r#"
fn main() -> Int {
    y = 1;
    return z;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(
            codes_of(&diagnostics),
            vec![codes::UNINITIALIZED_USE, codes::UNINITIALIZED_USE]
        );
    }

    #[test]
    fn a_missing_return_is_reported() {
        let src = r#"
fn main() -> Int {
    let x = 1;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::RETURN_TYPE]);
        assert!(diagnostics[0].message.contains("can reach its end"));
    }

    #[test]
    fn type_errors_are_reported_by_the_ownership_pass() {
        let src = r#"
fn main() -> Int {
    let a = 1;
    let b: Bool = a;
    return a;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::BINDING_TYPE]);
    }

    #[test]
    fn returning_the_wrong_type_is_reported() {
        let src = r#"
fn main() -> Int {
    return true;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::RETURN_TYPE]);
        assert!(diagnostics[0].message.contains("returns `Int`"));
    }

    #[test]
    fn argument_type_mismatches_are_reported() {
        let src = r#"
fn first(a: Array<Int>) -> Int { return a[0]; }
fn main() -> Int {
    return first(1);
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::ARGUMENT_TYPE]);
        assert!(diagnostics[0].message.contains("Array<Int>"));
    }

    #[test]
    fn non_boolean_conditions_are_reported() {
        let src = r#"
fn main() -> Int {
    if 1 {
        return 1;
    }
    return 0;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::OPERAND_TYPE]);
        assert!(diagnostics[0].message.contains("must be `Bool`"));
    }

    #[test]
    fn contracts_can_mention_move_only_parameters_without_moving_them() {
        check_ok(
            r#"
fn head(a: Array<Int>) -> Int
    requires len(a) > 0
    ensures result == a[0]
{
    return a[0];
}
"#,
        );
    }

    #[test]
    fn ensures_may_use_the_result_binding() {
        check_ok(
            r#"
fn inc(x: Int) -> Int
    ensures result > x
{
    return x + 1;
}
"#,
        );
    }

    #[test]
    fn a_non_boolean_contract_is_reported() {
        let src = r#"
fn f(x: Int) -> Int
    requires x
{
    return x;
}
"#;
        let diagnostics = check_diagnostics(src);
        assert_eq!(codes_of(&diagnostics), vec![codes::OPERAND_TYPE]);
        assert!(diagnostics[0]
            .message
            .contains("`requires` must be a `Bool`"));
    }

    #[test]
    fn classifies_types() {
        assert_eq!(Class::of(&Type::Int), Class::Copy);
        assert_eq!(Class::of(&Type::Bool), Class::Copy);
        assert_eq!(Class::of(&Type::Array(Box::new(Type::Int))), Class::Move);
    }

    #[test]
    fn environment_join_keeps_only_shared_states() {
        let mut base = Environment::new();
        base.declare(
            "a",
            VariableState::Initialized {
                ty: Type::Int,
                span: Span::new(0, 1),
            },
        );
        base.declare(
            "b",
            VariableState::Initialized {
                ty: Type::Array(Box::new(Type::Int)),
                span: Span::new(0, 1),
            },
        );

        let mut then_env = base.clone();
        then_env.lookup_mut("b").expect("b");
        *then_env.lookup_mut("b").expect("b") = VariableState::Moved {
            ty: Type::Array(Box::new(Type::Int)),
            moved_at: Span::new(5, 6),
        };
        let else_env = base.clone();

        let joined = Environment::join(&base, &then_env, &else_env);
        assert!(joined.lookup("a").expect("a").is_usable());
        assert!(!joined.lookup("b").expect("b").is_usable());
    }

    #[test]
    fn moved_state_takes_precedence_when_merging() {
        let span = Span::new(0, 1);
        let array = Type::Array(Box::new(Type::Int));
        let initialized = VariableState::Initialized {
            ty: array.clone(),
            span,
        };
        let moved = VariableState::Moved {
            ty: array,
            moved_at: span,
        };
        assert_eq!(merge_states(&moved, &initialized), moved);
        assert_eq!(merge_states(&initialized, &moved), moved);
        assert_eq!(merge_states(&initialized, &initialized), initialized);
    }

    #[test]
    fn scopes_shadow_inner_bindings() {
        let mut env = Environment::new();
        env.declare(
            "x",
            VariableState::Initialized {
                ty: Type::Int,
                span: Span::new(0, 1),
            },
        );
        env.push_scope();
        env.declare(
            "x",
            VariableState::Initialized {
                ty: Type::Bool,
                span: Span::new(2, 3),
            },
        );
        assert_eq!(
            env.lookup("x").and_then(VariableState::ty),
            Some(&Type::Bool)
        );
        env.pop_scope();
        assert_eq!(
            env.lookup("x").and_then(VariableState::ty),
            Some(&Type::Int)
        );
        assert_eq!(env.depth(), 1);
    }

    #[test]
    fn declaring_twice_in_the_same_scope_fails() {
        let mut env = Environment::new();
        let state = VariableState::Initialized {
            ty: Type::Int,
            span: Span::new(0, 1),
        };
        assert!(env.declare("x", state.clone()));
        assert!(!env.declare("x", state));
    }
}
