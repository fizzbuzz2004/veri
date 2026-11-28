//! Lower the AST to register bytecode.
//!
//! ## Register allocation
//!
//! Registers `0..arity` hold the parameters for the whole function. Everything
//! else comes from a small stack of *free* temporaries:
//!
//! * `alloc` takes the lowest free register.
//! * `free` pushes it back, so a long expression reuses the same handful of
//!   registers instead of growing the frame.
//! * A local variable (`let` or a parameter) is *pinned*: it is marked live and
//!   never handed out as a temporary, because it must survive across
//!   statements.
//!
//! Expressions are evaluated left-to-right into fresh registers, which is why
//! `sub r2, r1, r0` can overwrite `r1` only after `r0` has been consumed.
//! Because the allocator hands out the *lowest* free register, the first
//! temporary is always `arity`, which keeps generated code easy to read in
//! `disasm` output.
//!
//! ## Control flow
//!
//! `if`/`else` and `while` compile to compare-and-jump on labels; labels are
//! patched into instruction indices after the body is emitted, so no relocation
//! step is needed.

use crate::ast::*;
use crate::bytecode::{BytecodeProgram, Const, Function, Inst, Label, Reg};
use crate::types::Signatures;
use std::collections::{BTreeMap, BTreeSet};

/// A problem that stops compilation.
///
/// These are *compiler* limits rather than program errors: the verifier accepts
/// any number of locals, but a frame only has 255 registers. The CLI reports
/// this as an ordinary error instead of panicking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError {
    pub message: String,
}

impl CompileError {
    fn new(message: impl Into<String>) -> Self {
        CompileError {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CompileError {}

/// Maximum number of registers in one frame.
pub const MAX_REGISTERS: usize = u8::MAX as usize;

/// Compiles a whole program, resolving calls against `sigs`.
pub fn compile(program: &Program, sigs: &Signatures) -> Result<BytecodeProgram, CompileError> {
    // Function indices are assigned up front so a call can be emitted before
    // the callee is compiled (mutual recursion has no ordering problem).
    let mut indices: BTreeMap<String, usize> = BTreeMap::new();
    for (index, function) in program.functions.iter().enumerate() {
        indices.insert(function.name.name.clone(), index);
    }

    let mut functions = Vec::with_capacity(program.functions.len());
    for function in &program.functions {
        functions.push(compile_function(function, sigs, &indices)?);
    }

    let main = indices.get("main").copied().ok_or_else(|| {
        CompileError::new("program has no `main` function, so there is nothing to run")
    })?;
    Ok(BytecodeProgram::new(functions, main))
}

fn compile_function(
    function: &FnDecl,
    sigs: &Signatures,
    indices: &BTreeMap<String, usize>,
) -> Result<Function, CompileError> {
    let mut compiler = FunctionCompiler {
        sigs,
        indices,
        name: function.name.name.clone(),
        code: Vec::new(),
        free: Vec::new(),
        pinned: BTreeSet::new(),
        locals: BTreeMap::new(),
        pins: BTreeMap::new(),
        highest: 0,
    };

    // Parameters own registers `0..arity`.
    for (index, param) in function.params.iter().enumerate() {
        let reg =
            u8::try_from(index).map_err(|_| CompileError::new("too many parameters (max 255)"))?;
        compiler.locals.insert(param.name.name.clone(), reg);
        compiler.pins.insert(param.name.name.clone(), 1);
        compiler.pinned.insert(reg);
        compiler.note(reg);
    }

    compiler.block(&function.body)?;

    // A function whose body falls off the end still has to return something the
    // verifier already proved well typed; `ret r0` keeps the frame honest.
    let ends_with_ret = compiler
        .code
        .last()
        .is_some_and(|inst| matches!(inst, Inst::Ret { .. }));
    if !ends_with_ret {
        let value = compiler.alloc()?;
        compiler.emit(Inst::LoadConst {
            dest: value,
            value: Const::Int(0),
        });
        compiler.emit(Inst::Ret { value });
    }

    let registers = compiler.registers();
    Ok(Function::new(
        compiler.name,
        function.params.len(),
        registers,
        compiler.code,
    ))
}

struct FunctionCompiler<'a> {
    /// Used to check call arity, which keeps a bad hand-written AST from
    /// producing a frame with the wrong number of arguments.
    sigs: &'a Signatures,
    indices: &'a BTreeMap<String, usize>,
    name: String,
    code: Vec<Inst>,
    /// Free temporaries, kept sorted-ascending on use.
    free: Vec<Reg>,
    /// Registers holding parameters or `let` locals. They are never returned to
    /// the pool, because later statements and nested expressions still need
    /// them.
    pinned: BTreeSet<Reg>,
    /// Every local binding, in source order, so inner scopes can be restored.
    locals: BTreeMap<String, Reg>,
    /// Names that must keep their register: parameters and `let` bindings.
    pins: BTreeMap<String, u32>,
    highest: usize,
}

impl<'a> FunctionCompiler<'a> {
    fn note(&mut self, reg: Reg) {
        self.highest = self.highest.max(reg as usize + 1);
    }

    fn emit(&mut self, inst: Inst) {
        for reg in inst.registers() {
            self.note(reg);
        }
        self.code.push(inst);
    }

    /// Number of registers the frame needs.
    fn registers(&self) -> u8 {
        self.highest.max(1) as u8
    }

    /// Takes the lowest free register, preferring reuse over growth.
    fn alloc(&mut self) -> Result<Reg, CompileError> {
        if let Some(index) = self.free.iter().position(|_| true) {
            let reg = self.free.remove(index);
            return Ok(reg);
        }
        if self.highest > MAX_REGISTERS {
            return Err(CompileError::new(format!(
                "`{}` needs more than {MAX_REGISTERS} registers; split it into smaller functions",
                self.name
            )));
        }
        let reg = self.highest as Reg;
        self.highest += 1;
        Ok(reg)
    }

    /// Returns a temporary to the pool.
    ///
    /// A register holding a parameter or a `let` local is *never* pooled: the
    /// next statement may still read it, so recycling it would silently
    /// overwrite the variable (this is how `n > 0` once clobbered `n`).
    fn release(&mut self, reg: Reg) {
        if self.pinned.contains(&reg) {
            return;
        }
        if (reg as usize) < self.highest && !self.free.contains(&reg) {
            self.free.push(reg);
            self.free.sort_unstable();
        }
    }

    fn label(&mut self) -> Label {
        self.code.len()
    }

    fn patch_jump(&mut self, at: usize, target: Label) {
        match &mut self.code[at] {
            Inst::Jump { target: slot } | Inst::JumpIfFalse { target: slot, .. } => {
                *slot = target;
            }
            other => panic!("instruction {at} is not a jump: {other:?}"),
        }
    }

    fn block(&mut self, block: &Block) -> Result<(), CompileError> {
        // `let` bindings are visible only inside the block they appear in, so
        // remember any outer binding they shadow and put it back afterwards.
        let mut shadowed: Vec<(String, Reg)> = Vec::new();
        for stmt in &block.stmts {
            let StmtKind::Let { name, .. } = &stmt.kind else {
                continue;
            };
            if let Some(reg) = self.locals.get(&name.name).copied() {
                shadowed.push((name.name.clone(), reg));
            }
        }

        for stmt in &block.stmts {
            self.stmt(stmt)?;
        }

        for (name, reg) in shadowed {
            if self.pins.contains_key(&name) {
                self.locals.insert(name, reg);
            } else {
                self.locals.remove(&name);
                self.release(reg);
            }
        }
        Ok(())
    }

    fn stmt(&mut self, stmt: &Stmt) -> Result<(), CompileError> {
        match &stmt.kind {
            StmtKind::Let {
                name, initializer, ..
            } => {
                let source = self.expr(initializer)?;
                // The binding gets its own pinned register so later statements
                // can use it after the initializer's temporaries are recycled.
                if let Some(previous) = self.locals.get(&name.name).copied() {
                    // Rebinding in an inner block: reuse the same slot.
                    self.pins.insert(name.name.clone(), 1);
                    self.release(previous);
                }
                let dest = self.alloc()?;
                self.emit(Inst::Move { dest, src: source });
                self.locals.insert(name.name.clone(), dest);
                self.pins.insert(name.name.clone(), 1);
                self.pinned.insert(dest);
                self.release(source);
                Ok(())
            }
            StmtKind::Assign { target, value } => {
                let Some(dest) = self.locals.get(&target.name).copied() else {
                    return Err(CompileError::new(format!(
                        "assignment to unknown variable `{}`",
                        target.name
                    )));
                };
                let source = self.expr(value)?;
                self.emit(Inst::Move { dest, src: source });
                if source != dest {
                    self.release(source);
                }
                Ok(())
            }
            StmtKind::Return(value) => {
                let value = match value {
                    Some(expr) => self.expr(expr)?,
                    // `return;` is rejected earlier, but keep the VM total.
                    None => {
                        let reg = self.alloc()?;
                        self.emit(Inst::LoadConst {
                            dest: reg,
                            value: Const::Int(0),
                        });
                        reg
                    }
                };
                self.emit(Inst::Ret { value });
                Ok(())
            }
            StmtKind::Expr(expr) => {
                let reg = self.expr(expr)?;
                self.release(reg);
                Ok(())
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => self.if_stmt(condition, then_branch, else_branch.as_ref()),
            StmtKind::While { condition, body } => self.while_stmt(condition, body),
        }
    }

    fn if_stmt(
        &mut self,
        condition: &Expr,
        then_branch: &Block,
        else_branch: Option<&Block>,
    ) -> Result<(), CompileError> {
        let cond = self.expr(condition)?;
        let skip_then = self.label();
        self.emit(Inst::JumpIfFalse {
            cond,
            target: usize::MAX,
        });
        self.release(cond);

        self.block(then_branch)?;

        match else_branch {
            Some(else_branch) => {
                let skip_else = self.label();
                self.emit(Inst::Jump { target: usize::MAX });
                let then_end = self.label();
                self.patch_jump(skip_then, then_end);

                self.block(else_branch)?;
                let end = self.label();
                self.patch_jump(skip_else, end);
            }
            None => {
                let end = self.label();
                self.patch_jump(skip_then, end);
            }
        }
        Ok(())
    }

    fn while_stmt(&mut self, condition: &Expr, body: &Block) -> Result<(), CompileError> {
        let start = self.label();
        let cond = self.expr(condition)?;
        let exit = self.label();
        self.emit(Inst::JumpIfFalse {
            cond,
            target: usize::MAX,
        });
        self.release(cond);

        self.block(body)?;
        self.emit(Inst::Jump { target: start });
        let end = self.label();
        self.patch_jump(exit, end);
        Ok(())
    }

    /// Compiles `expr` into a register and returns it. The caller owns the
    /// register and must `release` it.
    fn expr(&mut self, expr: &Expr) -> Result<Reg, CompileError> {
        match &expr.kind {
            ExprKind::Int(value) => {
                let dest = self.alloc()?;
                self.emit(Inst::LoadConst {
                    dest,
                    value: Const::Int(*value),
                });
                Ok(dest)
            }
            ExprKind::Bool(value) => {
                let dest = self.alloc()?;
                self.emit(Inst::LoadConst {
                    dest,
                    value: Const::Bool(*value),
                });
                Ok(dest)
            }
            ExprKind::Var(name) => {
                if let Some(reg) = self.locals.get(name).copied() {
                    return Ok(reg);
                }
                Err(CompileError::new(format!("unknown variable `{name}`")))
            }
            ExprKind::ArrayLit(items) => {
                let mut elems = Vec::with_capacity(items.len());
                for item in items {
                    elems.push(self.expr(item)?);
                }
                let dest = self.alloc()?;
                self.emit(Inst::NewArray {
                    dest,
                    elems: elems.clone(),
                });
                for reg in elems {
                    self.release(reg);
                }
                Ok(dest)
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let left = self.expr(lhs)?;
                let right = self.expr(rhs)?;
                // The destination must be a *fresh* register: an operand may
                // be a pinned local, and writing the result there would
                // destroy it (e.g. `n > 0` must not clobber `n`).
                let dest = self.alloc()?;
                let inst = binary_inst(*op, left, right).with_dest(dest);
                self.emit(inst);
                self.release(left);
                self.release(right);
                Ok(dest)
            }
            ExprKind::Unary { op, operand } => {
                let src = self.expr(operand)?;
                let dest = self.alloc()?;
                match op {
                    UnOp::Neg => self.emit(Inst::Neg { dest, src }),
                    UnOp::Not => self.emit(Inst::Not { dest, src }),
                }
                self.release(src);
                Ok(dest)
            }
            ExprKind::Index { array, index } => {
                let array = self.expr(array)?;
                let index = self.expr(index)?;
                let dest = self.alloc()?;
                self.emit(Inst::ArrayGet { dest, array, index });
                self.release(array);
                self.release(index);
                Ok(dest)
            }
            ExprKind::Len(operand) => {
                let array = self.expr(operand)?;
                let dest = self.alloc()?;
                self.emit(Inst::ArrayLen { dest, array });
                self.release(array);
                Ok(dest)
            }
            ExprKind::Call { callee, args } => {
                let callee_id = self.indices.get(&callee.name).copied().ok_or_else(|| {
                    CompileError::new(format!("call to unknown function `{}`", callee.name))
                })?;
                let arity = self
                    .sigs
                    .get(&callee.name)
                    .map_or(args.len(), |s| s.params.len());
                if arity != args.len() {
                    return Err(CompileError::new(format!(
                        "call to `{}` passes {} argument(s) but it takes {arity}",
                        callee.name,
                        args.len()
                    )));
                }
                let mut regs = Vec::with_capacity(args.len());
                for arg in args {
                    regs.push(self.expr(arg)?);
                }
                let dest = self.alloc()?;
                self.emit(Inst::Call {
                    dest,
                    callee: callee_id,
                    args: regs.clone(),
                });
                for reg in regs {
                    self.release(reg);
                }
                Ok(dest)
            }
        }
    }
}

/// The instruction for a binary operator, with a placeholder destination that
/// the caller replaces.
fn binary_inst(op: BinOp, lhs: Reg, rhs: Reg) -> Inst {
    let dest = 0;
    match op {
        BinOp::Add => Inst::Add { dest, lhs, rhs },
        BinOp::Sub => Inst::Sub { dest, lhs, rhs },
        BinOp::Mul => Inst::Mul { dest, lhs, rhs },
        BinOp::Div => Inst::Div { dest, lhs, rhs },
        BinOp::Rem => Inst::Mod { dest, lhs, rhs },
        BinOp::Lt => Inst::CmpLt { dest, lhs, rhs },
        BinOp::Le => Inst::CmpLe { dest, lhs, rhs },
        BinOp::Gt => Inst::CmpGt { dest, lhs, rhs },
        BinOp::Ge => Inst::CmpGe { dest, lhs, rhs },
        BinOp::Eq => Inst::CmpEq { dest, lhs, rhs },
        BinOp::Ne => Inst::CmpNe { dest, lhs, rhs },
        BinOp::And => Inst::And { dest, lhs, rhs },
        BinOp::Or => Inst::Or { dest, lhs, rhs },
    }
}

impl Inst {
    /// Returns this instruction with its destination replaced.
    fn with_dest(self, new_dest: Reg) -> Inst {
        match self {
            Inst::Add { lhs, rhs, .. } => Inst::Add {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::Sub { lhs, rhs, .. } => Inst::Sub {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::Mul { lhs, rhs, .. } => Inst::Mul {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::Div { lhs, rhs, .. } => Inst::Div {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::Mod { lhs, rhs, .. } => Inst::Mod {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::CmpLt { lhs, rhs, .. } => Inst::CmpLt {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::CmpLe { lhs, rhs, .. } => Inst::CmpLe {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::CmpGt { lhs, rhs, .. } => Inst::CmpGt {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::CmpGe { lhs, rhs, .. } => Inst::CmpGe {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::CmpEq { lhs, rhs, .. } => Inst::CmpEq {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::CmpNe { lhs, rhs, .. } => Inst::CmpNe {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::And { lhs, rhs, .. } => Inst::And {
                dest: new_dest,
                lhs,
                rhs,
            },
            Inst::Or { lhs, rhs, .. } => Inst::Or {
                dest: new_dest,
                lhs,
                rhs,
            },
            other => other,
        }
    }
}

/// Compiles a program that has already been checked, panicking on a compiler
/// limit. Tests and the CLI use [`compile`] so the error stays reportable.
pub fn compile_checked(program: &Program, sigs: &Signatures) -> BytecodeProgram {
    compile(program, sigs).expect("program compiled")
}
