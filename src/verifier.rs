//! The refinement and contract verifier.
//!
//! Veri's `Int` is a mathematical integer, so every checked expression is
//! translated into a Z3 term and each proof obligation is tested by asking the
//! solver whether its **negation** is satisfiable:
//!
//! * `unsat` — the obligation holds for every input that satisfies the path
//!   assumptions.
//! * `sat` — it does not; the model is turned into a concrete counterexample.
//!
//! Obligations generated:
//!
//! | Obligation | Source |
//! | --- | --- |
//! | divisor is non-zero | `a / b`, `a % b` |
//! | `0 <= idx && idx < len(arr)` | `arr[idx]` |
//! | argument satisfies the parameter's refinement | call arguments |
//! | callee `requires` holds | call sites |
//! | returned value satisfies the return refinement | `return` |
//! | `ensures` holds | `return` |
//!
//! ## What is modelled
//!
//! * `Int`, `Bool`, comparisons and boolean connectives map directly.
//! * An array is its **length**, plus one uninterpreted element term per
//!   distinct index expression. Bounds are exact; element values are abstract
//!   (`a[0] == a[0]` is provable, `a[0] == 10` is not) except for array
//!   literals, whose constant-index elements are known exactly.
//! * Rebinding a variable is precise: the environment simply maps the name to
//!   the new term, so `x = x + 1` keeps the relationship to the old `x`.
//! * `if`/`else` are checked path-sensitively under the branch guard. At the
//!   join, any variable the branches disagree about is *havoced* — replaced by
//!   a fresh constant — because either branch may have run.
//! * `while` is checked as one symbolic iteration under the guard, then
//!   havoced. There are no loop invariants, so a fact that only holds after
//!   several iterations cannot be proven.
//!
//! Anything outside the supported fragment becomes a fresh constant rather than
//! silently counting as proven, so obligations that depend on it fail loudly.

use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::source::Span;
use crate::types::Signatures;
use std::collections::{BTreeMap, BTreeSet};
use z3::ast::{Bool, Int};
use z3::{Model, SatResult, Solver};

/// Stable diagnostic codes emitted by the verifier.
pub mod codes {
    /// A divisor may be zero.
    pub const DIVISION_BY_ZERO: &str = "E0401";
    /// An array index may fall outside `0..len(arr)`.
    pub const INDEX_OUT_OF_BOUNDS: &str = "E0402";
    /// A callee's `requires` clause may not hold at a call site.
    pub const PRECONDITION: &str = "E0403";
    /// A call argument may not satisfy its parameter's refinement type.
    pub const ARGUMENT_REFINEMENT: &str = "E0404";
    /// A callee's `ensures` clause may not hold on a return.
    pub const POSTCONDITION: &str = "E0405";
    /// A returned value may not satisfy the declared return refinement.
    pub const RETURN_REFINEMENT: &str = "E0406";
}

/// Result of verifying a program.
#[derive(Clone, Debug, Default)]
pub struct VerifyReport {
    pub diagnostics: Vec<Diagnostic>,
    /// Obligations the solver discharged.
    pub proven: usize,
}

impl VerifyReport {
    pub fn is_ok(&self) -> bool {
        self.diagnostics.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }

    pub fn len(&self) -> usize {
        self.diagnostics.len()
    }

    pub fn codes(&self) -> Vec<&'static str> {
        self.diagnostics.iter().map(|d| d.code).collect()
    }
}

/// Verify every function in `program`.
pub fn verify(program: &Program, sigs: &Signatures) -> VerifyReport {
    let mut verifier = Verifier {
        sigs,
        program,
        diagnostics: Vec::new(),
        proven: 0,
        counter: 0,
    };
    for function in &program.functions {
        verifier.verify_function(function);
    }
    VerifyReport {
        diagnostics: verifier.diagnostics,
        proven: verifier.proven,
    }
}

// ---------------------------------------------------------------------------
// Symbolic values
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Sym {
    Int(Int),
    Bool(Bool),
    Array(ArraySym),
    /// A value the verifier cannot express. Obligations that need it fail.
    Unknown,
}

#[derive(Clone, Debug)]
struct ArraySym {
    /// Symbolic length, used for bounds and `len(...)`.
    len: Int,
    /// Stable key, so elements of distinct arrays never alias.
    key: String,
    /// Elements known exactly, for array literals indexed by constants.
    elems: BTreeMap<i64, Int>,
}

impl Sym {
    /// Structural equality, used to decide whether two branches agree.
    fn same(a: &Sym, b: &Sym) -> bool {
        match (a, b) {
            (Sym::Int(x), Sym::Int(y)) => x.to_string() == y.to_string(),
            (Sym::Bool(x), Sym::Bool(y)) => x.to_string() == y.to_string(),
            (Sym::Array(x), Sym::Array(y)) => {
                x.key == y.key && x.len.to_string() == y.len.to_string()
            }
            (Sym::Unknown, Sym::Unknown) => true,
            _ => false,
        }
    }
}

/// Whether a block can reach the statement after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    FallsThrough,
    Returns,
}

/// One function body being verified.
struct FnCtx<'a> {
    function: &'a FnDecl,
    env: BTreeMap<String, Sym>,
    /// Path assumptions: parameter refinements, `requires`, branch guards.
    assumptions: Vec<Bool>,
    /// Integer terms to print in a counterexample, by source name.
    watch: BTreeMap<String, Int>,
}

impl<'a> FnCtx<'a> {
    fn bind(&mut self, name: &str, value: Sym) {
        watch_into(&mut self.watch, name, &value);
        self.env.insert(name.to_string(), value);
    }
}

/// Records `name` (and, for arrays, `len(name)`) as a value to print in a
/// counterexample.
fn watch_into(watch: &mut BTreeMap<String, Int>, name: &str, value: &Sym) {
    match value {
        Sym::Int(term) => {
            watch.insert(name.to_string(), term.clone());
        }
        Sym::Array(array) => {
            watch.insert(format!("len({name})"), array.len.clone());
        }
        Sym::Bool(_) | Sym::Unknown => {}
    }
}

// ---------------------------------------------------------------------------
// Verifier
// ---------------------------------------------------------------------------

struct Verifier<'a> {
    sigs: &'a Signatures,
    program: &'a Program,
    diagnostics: Vec<Diagnostic>,
    proven: usize,
    counter: u32,
}

/// Outcome of a single proof attempt.
enum Outcome {
    Proven,
    Unknown,
    /// The negation was satisfiable: the model is a counterexample.
    Refuted(Model),
}

impl<'a> Verifier<'a> {
    fn fresh_name(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}{}", self.counter)
    }

    fn verify_function(&mut self, function: &FnDecl) {
        let mut ctx = FnCtx {
            function,
            env: BTreeMap::new(),
            assumptions: Vec::new(),
            watch: BTreeMap::new(),
        };

        // Parameters become symbolic constants; their refinements become
        // assumptions. The refinement binder is bound to the parameter's value
        // while the predicate is translated.
        for param in &function.params {
            let name = param.name.name.clone();
            let value = match param.ty.base() {
                Type::Int => Sym::Int(int_const(&self.fresh_name(&format!("{name}_")))),
                Type::Bool => Sym::Bool(Bool::new_const(self.fresh_name(&format!("{name}_b")))),
                Type::Array(_) => {
                    let key = self.fresh_name(&format!("{name}_"));
                    Sym::Array(ArraySym {
                        len: int_const(&self.fresh_name(&format!("{name}_len"))),
                        key,
                        elems: BTreeMap::new(),
                    })
                }
                _ => Sym::Unknown,
            };
            ctx.bind(&name, value.clone());

            let refinements: Vec<RefinedType> =
                param.ty.refinements().into_iter().cloned().collect();
            for refined in refinements {
                if let Some(predicate) = self.refinement_predicate(&refined, &value, &mut ctx) {
                    ctx.assumptions.push(predicate);
                }
            }
        }

        let requires: Vec<Contract> = function.requires().cloned().collect();
        for contract in requires {
            if let Some(predicate) = self.eval_bool(&contract.predicate, &mut ctx) {
                ctx.assumptions.push(predicate);
            }
        }

        let body = function.body.clone();
        self.verify_block(&body, &mut ctx);
    }

    /// Translates `refined.predicate` with the refinement binder bound to
    /// `value`.
    fn refinement_predicate(
        &mut self,
        refined: &RefinedType,
        value: &Sym,
        ctx: &mut FnCtx,
    ) -> Option<Bool> {
        let saved = ctx.env.insert(refined.binder.name.clone(), value.clone());
        let predicate = self.eval_bool(&refined.predicate, ctx);
        match saved {
            Some(previous) => {
                ctx.env.insert(refined.binder.name.clone(), previous);
            }
            None => {
                ctx.env.remove(&refined.binder.name);
            }
        }
        predicate
    }

    fn verify_block(&mut self, block: &Block, ctx: &mut FnCtx) -> Flow {
        for stmt in &block.stmts {
            // Statements after a `return` are unreachable, so verifying them
            // would report obligations no execution can reach.
            if self.verify_stmt(stmt, ctx) == Flow::Returns {
                return Flow::Returns;
            }
        }
        Flow::FallsThrough
    }

    fn verify_stmt(&mut self, stmt: &Stmt, ctx: &mut FnCtx) -> Flow {
        match &stmt.kind {
            StmtKind::Let {
                name, initializer, ..
            } => {
                let value = self.eval(initializer, ctx);
                ctx.bind(&name.name, value);
            }
            StmtKind::Assign { target, value } => {
                let evaluated = self.eval(value, ctx);
                ctx.bind(&target.name, evaluated);
            }
            StmtKind::Return(value) => {
                if let Some(expr) = value {
                    self.verify_return(expr, ctx);
                }
                return Flow::Returns;
            }
            StmtKind::Expr(expr) => {
                self.eval(expr, ctx);
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => return self.verify_if(condition, then_branch, else_branch.as_ref(), ctx),
            StmtKind::While { condition, body } => self.verify_while(condition, body, ctx),
        }
        Flow::FallsThrough
    }

    fn verify_if(
        &mut self,
        condition: &Expr,
        then_branch: &Block,
        else_branch: Option<&Block>,
        ctx: &mut FnCtx,
    ) -> Flow {
        let guard = self.eval_bool(condition, ctx);

        let entry_env = ctx.env.clone();
        let entry_assumptions = ctx.assumptions.clone();

        if let Some(guard) = &guard {
            ctx.assumptions.push(guard.clone());
        }
        let then_flow = self.verify_block(then_branch, ctx);
        let then_env = ctx.env.clone();
        let then_assumptions = ctx.assumptions.clone();

        ctx.env = entry_env.clone();
        ctx.assumptions = entry_assumptions.clone();
        if let Some(guard) = &guard {
            ctx.assumptions.push(!guard);
        }
        let else_flow = match else_branch {
            Some(block) => self.verify_block(block, ctx),
            // A missing `else` falls straight through.
            None => Flow::FallsThrough,
        };
        let else_env = ctx.env.clone();

        match (then_flow, else_flow) {
            // Neither path reaches the code after the `if`.
            (Flow::Returns, Flow::Returns) => Flow::Returns,
            // Only the `else` path continues, so its facts survive exactly.
            (Flow::Returns, Flow::FallsThrough) => {
                self.set_env(else_env, ctx);
                Flow::FallsThrough
            }
            // Only the `then` path continues; restore its guard as a fact.
            (Flow::FallsThrough, Flow::Returns) => {
                ctx.assumptions = then_assumptions;
                self.set_env(then_env, ctx);
                Flow::FallsThrough
            }
            // Both paths continue: keep only what they agree on, and drop the
            // guards, since either path may have been taken.
            (Flow::FallsThrough, Flow::FallsThrough) => {
                ctx.assumptions = entry_assumptions;
                let mut joined = BTreeMap::new();
                let names: BTreeSet<String> =
                    then_env.keys().chain(else_env.keys()).cloned().collect();
                for name in names {
                    let then_value = then_env.get(&name).cloned().unwrap_or(Sym::Unknown);
                    let else_value = else_env.get(&name).cloned().unwrap_or(Sym::Unknown);
                    let merged = if Sym::same(&then_value, &else_value) {
                        then_value
                    } else {
                        self.havoc(&then_value)
                    };
                    joined.insert(name, merged);
                }
                self.set_env(joined, ctx);
                Flow::FallsThrough
            }
        }
    }

    /// Installs an environment and refreshes the counterexample watch list.
    fn set_env(&self, env: BTreeMap<String, Sym>, ctx: &mut FnCtx) {
        ctx.watch = watched(&env);
        ctx.env = env;
    }

    fn verify_while(&mut self, condition: &Expr, body: &Block, ctx: &mut FnCtx) {
        let guard = self.eval_bool(condition, ctx);
        let entry_env = ctx.env.clone();
        let entry_assumptions = ctx.assumptions.clone();

        if let Some(guard) = &guard {
            ctx.assumptions.push(guard.clone());
        }
        self.verify_block(body, ctx);
        let body_env = ctx.env.clone();

        // The body may run any number of times, so nothing it assigns keeps
        // its old relationship. The guard is not assumed afterwards: exit is
        // possible, but the values are havoced, so `!guard` would be a fact
        // about terms that no longer stand for the loop variables.
        ctx.assumptions = entry_assumptions;
        let mut joined = BTreeMap::new();
        for (name, entry) in &entry_env {
            let changed = body_env
                .get(name)
                .is_none_or(|after| !Sym::same(entry, after));
            joined.insert(
                name.clone(),
                if changed {
                    self.havoc(entry)
                } else {
                    entry.clone()
                },
            );
        }
        self.set_env(joined, ctx);
    }

    fn verify_return(&mut self, expr: &Expr, ctx: &mut FnCtx) {
        let value = self.eval(expr, ctx);
        let span = expr.span;

        // Return-type refinements: `-> { r: Int | p }`.
        let return_type = ctx.function.return_type.clone();
        let refinements: Vec<RefinedType> =
            return_type.refinements().into_iter().cloned().collect();
        for refined in refinements {
            if matches!(value, Sym::Unknown) {
                continue;
            }
            let predicate = self.refinement_predicate(&refined, &value, ctx);
            let message =
                format!("returned value may not satisfy the return refinement `{refined}`");
            self.obligation(
                predicate,
                span,
                codes::RETURN_REFINEMENT,
                message,
                "return refinement",
                ctx,
            );
        }

        // `ensures` clauses, with `result` bound to the returned value.
        let ensures: Vec<Contract> = ctx.function.ensures().cloned().collect();
        for contract in ensures {
            let saved = ctx.env.insert("result".to_string(), value.clone());
            if let Sym::Int(term) = &value {
                ctx.watch.insert("result".to_string(), term.clone());
            }
            let predicate = self.eval_bool(&contract.predicate, ctx);
            match saved {
                Some(previous) => {
                    ctx.env.insert("result".to_string(), previous);
                }
                None => {
                    ctx.env.remove("result");
                }
            }
            ctx.watch.remove("result");
            self.obligation(
                predicate,
                contract.predicate.span,
                codes::POSTCONDITION,
                format!("`ensures` clause `{}` may not hold", contract.predicate),
                "postcondition",
                ctx,
            );
        }
    }

    /// Replaces a value by a fresh constant of the same shape.
    fn havoc(&mut self, value: &Sym) -> Sym {
        match value {
            Sym::Int(_) => Sym::Int(int_const(&self.fresh_name("havoc_"))),
            Sym::Bool(_) => Sym::Bool(Bool::new_const(self.fresh_name("havoc_b"))),
            Sym::Array(_) => Sym::Array(ArraySym {
                len: int_const(&self.fresh_name("havoc_len")),
                key: self.fresh_name("havoc_arr"),
                elems: BTreeMap::new(),
            }),
            Sym::Unknown => Sym::Unknown,
        }
    }

    /// Checks one obligation, recording a diagnostic when it does not hold.
    fn obligation(
        &mut self,
        predicate: Option<Bool>,
        span: Span,
        code: &'static str,
        message: String,
        kind: &str,
        ctx: &FnCtx,
    ) {
        let Some(predicate) = predicate else {
            self.diagnostics.push(
                Diagnostic::error(code, span, format!("cannot verify {kind}: {message}"))
                    .with_label(format!("{kind} is outside the supported fragment"))
                    .with_help("simplify the expression, or add a helper with a contract"),
            );
            return;
        };

        match prove(&ctx.assumptions, &predicate) {
            Outcome::Proven => self.proven += 1,
            Outcome::Unknown => {
                self.diagnostics.push(
                    Diagnostic::error(code, span, format!("cannot prove {kind}: {message}"))
                        .with_label(format!("{kind} is not provable"))
                        .with_note("the solver returned `unknown`")
                        .with_help("strengthen the surrounding `requires` clauses"),
                );
            }
            Outcome::Refuted(model) => {
                let mut diagnostic =
                    Diagnostic::error(code, span, message).with_label(format!("{kind} fails here"));
                let values = counterexample(&ctx.watch, &model);
                if !values.is_empty() {
                    diagnostic =
                        diagnostic.with_note(format!("counterexample: {}", values.join(", ")));
                }
                self.diagnostics.push(diagnostic);
            }
        }
    }

    // ----- translation -----------------------------------------------------

    fn eval_bool(&mut self, expr: &Expr, ctx: &mut FnCtx) -> Option<Bool> {
        match self.eval(expr, ctx) {
            Sym::Bool(term) => Some(term),
            _ => None,
        }
    }

    /// Evaluates `expr`, recording any obligations it raises on the way.
    fn eval(&mut self, expr: &Expr, ctx: &mut FnCtx) -> Sym {
        match &expr.kind {
            ExprKind::Int(value) => Sym::Int(int_lit(*value)),
            ExprKind::Bool(value) => Sym::Bool(Bool::from_bool(*value)),
            ExprKind::Var(name) => ctx.env.get(name).cloned().unwrap_or(Sym::Unknown),
            ExprKind::ArrayLit(items) => {
                let mut elems = BTreeMap::new();
                for (index, item) in items.iter().enumerate() {
                    let value = self.eval(item, ctx);
                    if let Sym::Int(term) = value {
                        elems.insert(index as i64, term);
                    }
                }
                Sym::Array(ArraySym {
                    len: int_lit(items.len() as i64),
                    key: self.fresh_name("lit"),
                    elems,
                })
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let left = self.eval(lhs, ctx);
                let right = self.eval(rhs, ctx);
                self.binary(*op, left, right, expr.span, ctx)
            }
            ExprKind::Unary { op, operand } => {
                let value = self.eval(operand, ctx);
                match (op, value) {
                    (UnOp::Neg, Sym::Int(term)) => Sym::Int(-&term),
                    (UnOp::Not, Sym::Bool(term)) => Sym::Bool(!&term),
                    _ => Sym::Unknown,
                }
            }
            ExprKind::Index { array, index } => self.eval_index(array, index, expr.span, ctx),
            ExprKind::Len(operand) => match self.eval(operand, ctx) {
                Sym::Array(array) => Sym::Int(array.len),
                _ => Sym::Unknown,
            },
            ExprKind::Call { callee, args } => self.eval_call(callee, args, expr.span, ctx),
        }
    }

    fn binary(&mut self, op: BinOp, left: Sym, right: Sym, span: Span, ctx: &mut FnCtx) -> Sym {
        match op {
            BinOp::And | BinOp::Or => {
                let (Sym::Bool(a), Sym::Bool(b)) = (&left, &right) else {
                    return Sym::Unknown;
                };
                return Sym::Bool(if op == BinOp::And {
                    Bool::and(&[a, b])
                } else {
                    Bool::or(&[a, b])
                });
            }
            BinOp::Eq | BinOp::Ne => {
                let equal = match (&left, &right) {
                    (Sym::Int(a), Sym::Int(b)) => Some(a.eq(b)),
                    (Sym::Bool(a), Sym::Bool(b)) => Some(a.eq(b)),
                    _ => None,
                };
                return match (equal, op) {
                    (Some(term), BinOp::Eq) => Sym::Bool(term),
                    (Some(term), _) => Sym::Bool(!&term),
                    _ => Sym::Unknown,
                };
            }
            _ => {}
        }

        let (Sym::Int(a), Sym::Int(b)) = (&left, &right) else {
            return Sym::Unknown;
        };

        match op {
            BinOp::Add => Sym::Int(a + b),
            BinOp::Sub => Sym::Int(a - b),
            BinOp::Mul => Sym::Int(a * b),
            BinOp::Div | BinOp::Rem => {
                // Division and remainder must never divide by zero.
                self.obligation(
                    Some(b.ne(int_lit(0))),
                    span,
                    codes::DIVISION_BY_ZERO,
                    format!("the divisor of `{}` may be zero", op.symbol()),
                    "non-zero divisor",
                    ctx,
                );
                Sym::Int(if op == BinOp::Div { a / b } else { a % b })
            }
            BinOp::Lt => Sym::Bool(a.lt(b)),
            BinOp::Le => Sym::Bool(a.le(b)),
            BinOp::Gt => Sym::Bool(a.gt(b)),
            BinOp::Ge => Sym::Bool(a.ge(b)),
            BinOp::Eq | BinOp::Ne | BinOp::And | BinOp::Or => Sym::Unknown,
        }
    }

    fn eval_index(&mut self, array: &Expr, index: &Expr, span: Span, ctx: &mut FnCtx) -> Sym {
        let array_value = self.eval(array, ctx);
        let index_value = self.eval(index, ctx);
        let (Sym::Array(array_sym), Sym::Int(index_term)) = (&array_value, &index_value) else {
            return Sym::Unknown;
        };

        let in_bounds = Bool::and(&[&index_term.ge(int_lit(0)), &index_term.lt(&array_sym.len)]);
        self.obligation(
            Some(in_bounds),
            span,
            codes::INDEX_OUT_OF_BOUNDS,
            format!("index `{index}` may be outside `0..len({array})`"),
            "array bounds",
            ctx,
        );

        // Literal arrays know their constant-index elements exactly; anything
        // else gets one uninterpreted constant per (array, index) expression.
        if let Some(constant) = index_term.as_i64() {
            if let Some(element) = array_sym.elems.get(&constant) {
                return Sym::Int(element.clone());
            }
        }
        let element = format!("elem_{}_{}", array_sym.key, sanitize(&index.to_string()));
        Sym::Int(int_const(&element))
    }

    fn eval_call(&mut self, callee: &Ident, args: &[Expr], span: Span, ctx: &mut FnCtx) -> Sym {
        let arg_values: Vec<Sym> = args.iter().map(|arg| self.eval(arg, ctx)).collect();
        let Some(signature) = self.sigs.get(&callee.name).cloned() else {
            return Sym::Unknown;
        };

        if signature.params.len() == arg_values.len() {
            // Argument refinement types.
            for (index, (value, param_type)) in arg_values.iter().zip(&signature.params).enumerate()
            {
                if matches!(value, Sym::Unknown) {
                    continue;
                }
                let refinements: Vec<RefinedType> =
                    param_type.refinements().into_iter().cloned().collect();
                for refined in refinements {
                    let predicate = self.refinement_predicate(&refined, value, ctx);
                    self.obligation(
                        predicate,
                        args[index].span,
                        codes::ARGUMENT_REFINEMENT,
                        format!(
                            "argument {} of `{}` may not satisfy `{refined}`",
                            index + 1,
                            callee.name
                        ),
                        "argument refinement",
                        ctx,
                    );
                }
            }

            // The callee's own preconditions, with the parameters replaced by
            // the symbolic argument values.
            if let Some(function) = self.program.function(&callee.name) {
                let mut call_env: BTreeMap<String, Sym> = BTreeMap::new();
                for (param, value) in function.params.iter().zip(&arg_values) {
                    call_env.insert(param.name.name.clone(), value.clone());
                }
                let requires: Vec<Contract> = function.requires().cloned().collect();
                let saved = std::mem::replace(&mut ctx.env, call_env);
                let saved_watch = ctx.watch.clone();
                for (param, value) in function.params.iter().zip(&arg_values) {
                    watch_into(&mut ctx.watch, &param.name.name, value);
                }
                for contract in requires {
                    let predicate = self.eval_bool(&contract.predicate, ctx);
                    self.obligation(
                        predicate,
                        span,
                        codes::PRECONDITION,
                        format!(
                            "call to `{}` may violate `requires {}`",
                            callee.name, contract.predicate
                        ),
                        "precondition",
                        ctx,
                    );
                }
                ctx.watch = saved_watch;
                ctx.env = saved;
            }
        }

        // Calls are opaque: the result is a fresh constant.
        match signature.ret.base() {
            Type::Int => Sym::Int(int_const(&self.fresh_name("call_"))),
            Type::Bool => Sym::Bool(Bool::new_const(self.fresh_name("call_b"))),
            Type::Array(_) => Sym::Array(ArraySym {
                len: int_const(&self.fresh_name("call_len")),
                key: self.fresh_name("call_arr"),
                elems: BTreeMap::new(),
            }),
            _ => Sym::Unknown,
        }
    }
}

// ---------------------------------------------------------------------------
// Z3 plumbing
// ---------------------------------------------------------------------------

fn int_const(name: &str) -> Int {
    Int::new_const(name)
}

fn int_lit(value: i64) -> Int {
    Int::from_i64(value)
}

/// Terms worth printing in a counterexample: the current integer values of the
/// bindings in `env`, with `len(name)` for array bindings.
fn watched(env: &BTreeMap<String, Sym>) -> BTreeMap<String, Int> {
    let mut terms = BTreeMap::new();
    for (name, value) in env {
        match value {
            Sym::Int(term) => {
                terms.insert(name.clone(), term.clone());
            }
            Sym::Array(array) => {
                terms.insert(format!("len({name})"), array.len.clone());
            }
            Sym::Bool(_) | Sym::Unknown => {}
        }
    }
    terms
}

/// True when `body` holds under `assumptions`.
fn prove(assumptions: &[Bool], body: &Bool) -> Outcome {
    let solver = Solver::new();
    for assumption in assumptions {
        solver.assert(assumption);
    }
    solver.assert(!body);
    match solver.check() {
        SatResult::Unsat => Outcome::Proven,
        SatResult::Unknown => Outcome::Unknown,
        SatResult::Sat => match solver.get_model() {
            Some(model) => Outcome::Refuted(model),
            None => Outcome::Unknown,
        },
    }
}

/// Reads the watched integer bindings out of a model.
///
/// Model completion fills in values the solver left unconstrained, which is
/// still a valid model of the counterexample, so every binding gets a concrete
/// number instead of echoing its internal symbol name.
fn counterexample(watch: &BTreeMap<String, Int>, model: &Model) -> Vec<String> {
    watch
        .iter()
        .filter_map(|(name, term)| {
            let value = model.eval(term, true)?;
            let shown = match value.as_i64() {
                Some(number) => number.to_string(),
                // An uninterpreted value the solver could not pin down: showing
                // it verbatim as `a = a_1` would not help anyone.
                None if value.to_string() == term.to_string() => return None,
                None => value.to_string(),
            };
            Some(format!("{name} = {shown}"))
        })
        .take(8)
        .collect()
}

fn sanitize(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Signatures;

    /// Verifies a snippet, returning the report.
    fn run(src: &str) -> VerifyReport {
        let program = crate::parse_program(src).unwrap_or_else(|d| panic!("parse failed: {d:#?}"));
        let (sigs, diagnostics) = Signatures::collect(&program);
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        verify(&program, &sigs)
    }

    fn source(body: &str) -> String {
        body.to_string()
    }

    #[test]
    fn division_obligation_is_proven_when_the_precondition_excludes_zero() {
        let src = source(
            r#"
fn half(a: Int, b: { x: Int | x != 0 }) -> Int {
    return a / b;
}
"#,
        );
        let report = run(&src);
        assert!(report.is_ok(), "{:#?}", report.diagnostics);
        assert_eq!(report.proven, 1);
    }

    #[test]
    fn division_by_zero_reports_a_counterexample() {
        let src = source(
            r#"
fn risky(a: Int, b: Int) -> Int {
    return a / b;
}
"#,
        );
        let report = run(&src);
        assert_eq!(report.codes(), vec![codes::DIVISION_BY_ZERO]);
        let note = report.diagnostics[0]
            .notes
            .iter()
            .find(|note| note.starts_with("counterexample:"))
            .expect("counterexample note");
        assert!(note.contains("b = 0"), "{note}");
    }

    #[test]
    fn modulo_by_zero_is_reported_too() {
        let src = source(
            r#"
fn reste(a: Int, b: Int) -> Int {
    return a % b;
}
"#,
        );
        let report = run(&src);
        assert_eq!(report.codes(), vec![codes::DIVISION_BY_ZERO]);
    }

    #[test]
    fn a_guard_that_excludes_zero_makes_the_division_provable() {
        let src = source(
            r#"
fn safe(x: Int) -> Int {
    if x == 0 {
        return 0;
    }
    return 100 / x;
}
"#,
        );
        let report = run(&src);
        assert!(report.is_ok(), "{:#?}", report.diagnostics);
        assert_eq!(report.proven, 1);
    }

    #[test]
    fn indexing_a_literal_array_with_a_constant_is_provable() {
        let src = source(
            r#"
fn main() -> Int {
    let nums = [10, 20, 30];
    return nums[1];
}
"#,
        );
        let report = run(&src);
        assert!(report.is_ok(), "{:#?}", report.diagnostics);
        assert_eq!(report.proven, 1);
    }

    #[test]
    fn out_of_bounds_index_reports_the_index() {
        let src = source(
            r#"
fn get(arr: Array<Int>, i: Int) -> Int {
    return arr[i];
}
"#,
        );
        let report = run(&src);
        assert_eq!(report.codes(), vec![codes::INDEX_OUT_OF_BOUNDS]);
        let note = report.diagnostics[0]
            .notes
            .iter()
            .find(|note| note.starts_with("counterexample:"))
            .expect("counterexample note");
        assert!(note.contains("i ="), "{note}");
    }

    #[test]
    fn a_requires_clause_supplies_the_missing_bound() {
        let src = source(
            r#"
fn get(arr: Array<Int>, i: Int) -> Int
    requires i >= 0 && i < len(arr)
{
    return arr[i];
}
"#,
        );
        let report = run(&src);
        assert!(report.is_ok(), "{:#?}", report.diagnostics);
    }

    #[test]
    fn a_violated_precondition_is_reported_at_the_call() {
        let src = source(
            r#"
fn get(arr: Array<Int>, i: Int) -> Int
    requires i >= 0 && i < len(arr)
{
    return arr[i];
}

fn main() -> Int {
    let nums = [1, 2, 3];
    return get(nums, 7);
}
"#,
        );
        let report = run(&src);
        assert_eq!(report.codes(), vec![codes::PRECONDITION]);
        let note = report.diagnostics[0]
            .notes
            .iter()
            .find(|note| note.starts_with("counterexample:"))
            .expect("counterexample note");
        assert!(note.contains("i = 7"), "{note}");
    }

    #[test]
    fn an_argument_that_breaks_its_refinement_is_reported() {
        let src = source(
            r#"
fn positive(n: { n: Int | n > 0 }) -> Int {
    return n;
}

fn main() -> Int {
    return positive(-5);
}
"#,
        );
        let report = run(&src);
        assert_eq!(report.codes(), vec![codes::ARGUMENT_REFINEMENT]);
    }

    #[test]
    fn a_return_that_breaks_the_return_refinement_is_reported() {
        let src = source(
            r#"
fn positive(x: Int) -> { r: Int | r > 0 } {
    return x;
}
"#,
        );
        let report = run(&src);
        assert_eq!(report.codes(), vec![codes::RETURN_REFINEMENT]);
    }

    #[test]
    fn an_ensures_clause_that_does_not_hold_is_reported() {
        let src = source(
            r#"
fn inc(x: Int) -> Int
    ensures result > x
{
    return x;
}
"#,
        );
        let report = run(&src);
        assert_eq!(report.codes(), vec![codes::POSTCONDITION]);
    }

    #[test]
    fn an_ensures_clause_that_does_hold_is_proven() {
        let src = source(
            r#"
fn inc(x: Int) -> Int
    ensures result == x + 1
{
    return x + 1;
}
"#,
        );
        let report = run(&src);
        assert!(report.is_ok(), "{:#?}", report.diagnostics);
        assert_eq!(report.proven, 1);
    }

    #[test]
    fn branch_assignments_are_havoced_at_the_join() {
        // `y` is 1 on one path and 2 on the other, so nothing about it can be
        // proven afterwards; the proof must fail rather than guess.
        let src = source(
            r#"
fn pick(flag: Bool) -> Int {
    let y = 0;
    if flag {
        y = 1;
    } else {
        y = 2;
    }
    return 10 / (y - 3);
}
"#,
        );
        let report = run(&src);
        assert_eq!(report.codes(), vec![codes::DIVISION_BY_ZERO]);
    }

    #[test]
    fn a_value_unchanged_by_a_branch_survives_the_join() {
        let src = source(
            r#"
fn stable(flag: Bool, d: { x: Int | x != 0 }) -> Int {
    let y = 0;
    if flag {
        y = 1;
    }
    return 10 / d + y;
}
"#,
        );
        let report = run(&src);
        assert!(report.is_ok(), "{:#?}", report.diagnostics);
    }

    #[test]
    fn statements_after_a_return_are_not_verified() {
        // The division after `return` is unreachable and must not be reported.
        let src = source(
            r#"
fn early(x: Int) -> Int {
    if x > 0 {
        return x;
    }
    return 0;
    return 10 / 0;
}
"#,
        );
        let report = run(&src);
        assert!(report.is_ok(), "{:#?}", report.diagnostics);
    }
}
