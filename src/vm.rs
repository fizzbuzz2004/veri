//! The register-based virtual machine.
//!
//! A frame is a flat array of [`Value`] registers; there is no operand stack.
//! `vm::Machine::run` walks the instruction array with a program counter and a
//! call-stack of frames, so `Call` and `Ret` are ordinary jumps plus a frame
//! swap.
//!
//! ## Why there are no checks on the hot path
//!
//! The verifier proved, before compilation, that every array index is in
//! bounds and every divisor is non-zero. Repeating those checks here would cost
//! time and could never fire on a program that came through `veri check`.
//!
//! The VM is still *total* rather than panicking: if a hand-built
//! [`BytecodeProgram`] (a test, say) does divide by zero or read outside an
//! array, the machine stops and returns a [`VmError`]. That keeps the crate
//! free of `unwrap` on untrusted input while leaving the verified path
//! check-free.

use crate::bytecode::{BytecodeProgram, Const, FuncId, Function, Inst, Reg};
use std::fmt;

/// A runtime value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Int(i64),
    Bool(bool),
    Array(Vec<Value>),
}

impl Value {
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            Value::Int(_) => "Int",
            Value::Bool(_) => "Bool",
            Value::Array(_) => "Array",
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(value) => write!(f, "{value}"),
            Value::Bool(value) => write!(f, "{value}"),
            Value::Array(items) => {
                f.write_str("[")?;
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
        }
    }
}

/// A runtime failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VmError {
    /// Function the failure happened in.
    pub function: String,
    /// Instruction index inside that function.
    pub pc: usize,
    pub message: String,
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "runtime error in `{}` at instruction {}: {}",
            self.function, self.pc, self.message
        )
    }
}

impl std::error::Error for VmError {}

/// How many frames deep a program may recurse.
pub const MAX_DEPTH: usize = 1024;

/// The machine: the program plus a step counter and depth limit.
pub struct Machine<'a> {
    program: &'a BytecodeProgram,
    steps: u64,
    max_steps: u64,
    max_depth: usize,
}

impl<'a> Machine<'a> {
    pub fn new(program: &'a BytecodeProgram) -> Self {
        Machine {
            program,
            steps: 0,
            max_steps: 10_000_000,
            max_depth: MAX_DEPTH,
        }
    }

    /// Fails the run after `limit` instructions, so a runaway loop in a
    /// hand-written program cannot hang the process.
    pub fn with_step_limit(mut self, limit: u64) -> Self {
        self.max_steps = limit;
        self
    }

    /// Fails once `depth` frames are live.
    pub fn with_depth_limit(mut self, depth: usize) -> Self {
        self.max_depth = depth;
        self
    }

    /// Instructions executed by the last run.
    pub fn steps(&self) -> u64 {
        self.steps
    }

    /// Runs `main` with no arguments.
    pub fn run_main(&mut self) -> Result<Value, VmError> {
        self.run(self.program.main, &[])
    }

    /// Runs function `id` with `args` to completion.
    ///
    /// The loop is flat: a `Call` pushes a frame and continues, a `Ret` pops
    /// one and delivers its value to the caller, so nested Veri calls never
    /// consume host stack. Deep recursion is therefore bounded by
    /// [`MAX_DEPTH`] rather than by the Rust stack size.
    pub fn run(&mut self, id: FuncId, args: &[Value]) -> Result<Value, VmError> {
        self.steps = 0;
        // Copy the program reference out so instruction lookup borrows the
        // program rather than the machine; `self.steps` stays writable.
        let program = self.program;
        let mut frames: Vec<Frame> = Vec::new();
        let mut entry = self.enter(id, args.to_vec())?;

        loop {
            let function = lookup(program, entry.function)?;
            if self.steps >= self.max_steps {
                let limit = self.max_steps;
                return Err(entry.error(
                    function,
                    format!("exceeded the step limit of {limit} instructions"),
                ));
            }
            let inst = match function.code.get(entry.pc) {
                Some(inst) => inst.clone(),
                None => {
                    return Err(
                        entry.error(function, "ran past the end of the function".to_string())
                    )
                }
            };
            self.steps += 1;

            match inst {
                Inst::LoadConst { dest, value } => {
                    entry.store(dest, constant(value), function)?;
                }
                Inst::Move { dest, src } => {
                    let value = entry.load(src, function)?.clone();
                    entry.store(dest, value, function)?;
                }
                Inst::Add { dest, lhs, rhs }
                | Inst::Sub { dest, lhs, rhs }
                | Inst::Mul { dest, lhs, rhs }
                | Inst::Div { dest, lhs, rhs }
                | Inst::Mod { dest, lhs, rhs } => {
                    let left = entry.int(lhs, function)?;
                    let right = entry.int(rhs, function)?;
                    let result = match &inst {
                        Inst::Add { .. } => left.wrapping_add(right),
                        Inst::Sub { .. } => left.wrapping_sub(right),
                        Inst::Mul { .. } => left.wrapping_mul(right),
                        // Proven non-zero before compilation; a hand-built
                        // program gets a clean error rather than a panic.
                        Inst::Div { .. } => {
                            if right == 0 {
                                return Err(entry.error(function, "division by zero".to_string()));
                            }
                            left.wrapping_div(right)
                        }
                        _ => {
                            if right == 0 {
                                return Err(entry.error(function, "division by zero".to_string()));
                            }
                            left.wrapping_rem(right)
                        }
                    };
                    entry.store(dest, Value::Int(result), function)?;
                }
                Inst::Neg { dest, src } => {
                    let value = entry.int(src, function)?;
                    entry.store(dest, Value::Int(value.wrapping_neg()), function)?;
                }
                Inst::Not { dest, src } => {
                    let value = entry.bool(src, function)?;
                    entry.store(dest, Value::Bool(!value), function)?;
                }
                Inst::CmpLt { dest, lhs, rhs }
                | Inst::CmpLe { dest, lhs, rhs }
                | Inst::CmpGt { dest, lhs, rhs }
                | Inst::CmpGe { dest, lhs, rhs } => {
                    let left = entry.int(lhs, function)?;
                    let right = entry.int(rhs, function)?;
                    let result = match &inst {
                        Inst::CmpLt { .. } => left < right,
                        Inst::CmpLe { .. } => left <= right,
                        Inst::CmpGt { .. } => left > right,
                        _ => left >= right,
                    };
                    entry.store(dest, Value::Bool(result), function)?;
                }
                Inst::CmpEq { dest, lhs, rhs } | Inst::CmpNe { dest, lhs, rhs } => {
                    let equal = entry.load(lhs, function)? == entry.load(rhs, function)?;
                    let result = if matches!(inst, Inst::CmpEq { .. }) {
                        equal
                    } else {
                        !equal
                    };
                    entry.store(dest, Value::Bool(result), function)?;
                }
                Inst::And { dest, lhs, rhs } | Inst::Or { dest, lhs, rhs } => {
                    let left = entry.bool(lhs, function)?;
                    let right = entry.bool(rhs, function)?;
                    let result = if matches!(inst, Inst::And { .. }) {
                        left && right
                    } else {
                        left || right
                    };
                    entry.store(dest, Value::Bool(result), function)?;
                }
                Inst::Jump { target } => {
                    entry.pc = target;
                    continue;
                }
                Inst::JumpIfFalse { cond, target } => {
                    let cond = entry.bool(cond, function)?;
                    if !cond {
                        entry.pc = target;
                        continue;
                    }
                }
                Inst::NewArray { dest, elems } => {
                    let mut items = Vec::with_capacity(elems.len());
                    for reg in elems {
                        items.push(entry.load(reg, function)?.clone());
                    }
                    entry.store(dest, Value::Array(items), function)?;
                }
                Inst::ArrayGet { dest, array, index } => {
                    let index = entry.int(index, function)?;
                    let item = {
                        let items = entry.array(array, function)?;
                        let len = items.len();
                        items.get(index as usize).cloned().ok_or_else(|| {
                            entry.error(function, format!("index {index} is outside 0..{len}"))
                        })?
                    };
                    entry.store(dest, item, function)?;
                }
                Inst::ArraySet {
                    array,
                    index,
                    value,
                } => {
                    let index = entry.int(index, function)?;
                    let item = entry.load(value, function)?.clone();
                    // Check the target with a shared borrow first, so the
                    // error path never competes with a mutable one.
                    let len = entry.array(array, function)?.len();
                    if index < 0 || index as usize >= len {
                        return Err(
                            entry.error(function, format!("index {index} is outside 0..{len}"))
                        );
                    }
                    match entry.registers.get_mut(array as usize) {
                        Some(Value::Array(items)) => items[index as usize] = item,
                        _ => {
                            return Err(
                                entry.error(function, format!("register r{array} is not an array"))
                            )
                        }
                    }
                }
                Inst::ArrayLen { dest, array } => {
                    let len = entry.array(array, function)?.len();
                    entry.store(dest, Value::Int(len as i64), function)?;
                }
                Inst::Call { dest, callee, args } => {
                    let mut arguments = Vec::with_capacity(args.len());
                    for reg in args {
                        arguments.push(entry.load(reg, function)?.clone());
                    }
                    if frames.len() + 1 >= self.max_depth {
                        let limit = self.max_depth;
                        return Err(entry.error(function, format!("call depth exceeded {limit}")));
                    }
                    entry.pending_dest = dest;
                    frames.push(entry);
                    entry = self.enter(callee, arguments)?;
                    continue;
                }
                Inst::Ret { value } => {
                    let result = entry.load(value, function)?.clone();
                    match frames.pop() {
                        Some(mut caller) => {
                            let dest = caller.pending_dest;
                            let caller_function = lookup(program, caller.function)?;
                            caller.store(dest, result, caller_function)?;
                            caller.pc += 1;
                            entry = caller;
                            continue;
                        }
                        None => return Ok(result),
                    }
                }
            }

            entry.pc += 1;
        }
    }

    fn enter(&self, id: FuncId, args: Vec<Value>) -> Result<Frame, VmError> {
        let function = lookup(self.program, id)?;
        Frame::new(id, function, args)
    }
}

/// Looks up a function, reporting a missing index as a runtime error.
fn lookup(program: &BytecodeProgram, id: FuncId) -> Result<&Function, VmError> {
    program.function(id).ok_or_else(|| VmError {
        function: "<program>".to_string(),
        pc: 0,
        message: format!("no function with index {id}"),
    })
}

/// One activation record: registers plus the program counter.
#[derive(Clone, Debug)]
struct Frame {
    function: FuncId,
    registers: Vec<Value>,
    pc: usize,
    /// Register in the *caller* that receives this frame's result. Only
    /// meaningful while this frame sits on the call stack.
    pending_dest: Reg,
}

impl Frame {
    fn new(id: FuncId, function: &Function, args: Vec<Value>) -> Result<Frame, VmError> {
        if args.len() != function.arity {
            return Err(VmError {
                function: function.name.clone(),
                pc: 0,
                message: format!(
                    "expected {} argument(s) but {} were given",
                    function.arity,
                    args.len()
                ),
            });
        }
        let size = function.registers.max(1) as usize;
        let mut registers = vec![Value::Int(0); size];
        for (index, arg) in args.into_iter().enumerate() {
            registers[index] = arg;
        }
        Ok(Frame {
            function: id,
            registers,
            pc: 0,
            pending_dest: 0,
        })
    }

    fn load(&self, reg: Reg, function: &Function) -> Result<&Value, VmError> {
        self.registers
            .get(reg as usize)
            .ok_or_else(|| self.error(function, format!("register r{reg} is outside the frame")))
    }

    fn store(&mut self, reg: Reg, value: Value, function: &Function) -> Result<(), VmError> {
        match self.registers.get_mut(reg as usize) {
            Some(slot) => {
                *slot = value;
                Ok(())
            }
            None => Err(self.error(function, format!("register r{reg} is outside the frame"))),
        }
    }

    fn int(&self, reg: Reg, function: &Function) -> Result<i64, VmError> {
        let value = self.load(reg, function)?;
        value.as_int().ok_or_else(|| {
            self.error(
                function,
                format!(
                    "register r{reg} holds a {} where an Int was expected",
                    value.type_name()
                ),
            )
        })
    }

    fn bool(&self, reg: Reg, function: &Function) -> Result<bool, VmError> {
        let value = self.load(reg, function)?;
        value.as_bool().ok_or_else(|| {
            self.error(
                function,
                format!(
                    "register r{reg} holds a {} where a Bool was expected",
                    value.type_name()
                ),
            )
        })
    }

    fn array(&self, reg: Reg, function: &Function) -> Result<&Vec<Value>, VmError> {
        match self.load(reg, function)? {
            Value::Array(items) => Ok(items),
            other => Err(self.error(
                function,
                format!(
                    "register r{reg} holds a {} where an Array was expected",
                    other.type_name()
                ),
            )),
        }
    }

    fn error(&self, function: &Function, message: String) -> VmError {
        VmError {
            function: function.name.clone(),
            pc: self.pc,
            message,
        }
    }
}

fn constant(value: Const) -> Value {
    match value {
        Const::Int(value) => Value::Int(value),
        Const::Bool(value) => Value::Bool(value),
    }
}
