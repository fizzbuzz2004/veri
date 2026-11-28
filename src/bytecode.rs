//! Register-based bytecode.
//!
//! Every function owns a fixed window of registers (`u8`, so at most 255 per
//! function). Instructions name their operands by register, so the VM never
//! needs a value stack: evaluating an expression is a series of register
//! arithmetic operations, and temporaries are registers the allocator hands out
//! and takes back.
//!
//! Values themselves live in [`crate::vm::Value`]; this module only describes
//! the encoding so it can be inspected, printed and tested without running
//! anything.
//!
//! Safety checks (array bounds, non-zero divisors) are *not* encoded: the
//! verifier proves them before the program is compiled, so the VM does not pay
//! for them on the hot path. [`crate::vm`] still reports them as errors if a
//! hand-built program reaches one, rather than panicking.

use std::fmt;

/// Index of a register inside the current frame.
pub type Reg = u8;
/// Index into `BytecodeProgram::functions`.
pub type FuncId = usize;
/// Index of an instruction inside `Function::code`.
pub type Label = usize;

/// A constant operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Const {
    Int(i64),
    Bool(bool),
}

impl fmt::Display for Const {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Const::Int(value) => write!(f, "{value}"),
            Const::Bool(value) => write!(f, "{value}"),
        }
    }
}

/// One register-machine instruction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inst {
    /// `dest = const`
    LoadConst {
        dest: Reg,
        value: Const,
    },
    /// `dest = src`
    Move {
        dest: Reg,
        src: Reg,
    },

    Add {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    Sub {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    Mul {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    Div {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    Mod {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },

    /// `dest = -src`
    Neg {
        dest: Reg,
        src: Reg,
    },
    /// `dest = !src`
    Not {
        dest: Reg,
        src: Reg,
    },

    CmpLt {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    CmpLe {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    CmpGt {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    CmpGe {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    CmpEq {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    CmpNe {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },

    And {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    Or {
        dest: Reg,
        lhs: Reg,
        rhs: Reg,
    },

    /// Unconditional jump to `target`.
    Jump {
        target: Label,
    },
    /// Jump to `target` when `cond` is `false`.
    JumpIfFalse {
        cond: Reg,
        target: Label,
    },

    /// `dest = [elems...]`
    NewArray {
        dest: Reg,
        elems: Vec<Reg>,
    },
    /// `dest = array[index]`
    ArrayGet {
        dest: Reg,
        array: Reg,
        index: Reg,
    },
    /// `array[index] = value`
    ///
    /// Kept for the instruction set's completeness: Veri's surface syntax has
    /// no indexed assignment yet, so the compiler does not emit it.
    #[allow(dead_code)]
    ArraySet {
        array: Reg,
        index: Reg,
        value: Reg,
    },
    /// `dest = len(array)`
    ArrayLen {
        dest: Reg,
        array: Reg,
    },

    /// `dest = callee(args...)`
    Call {
        dest: Reg,
        callee: FuncId,
        args: Vec<Reg>,
    },
    /// Return `value` from the current function.
    Ret {
        value: Reg,
    },
}

impl Inst {
    /// True when control never falls through to the next instruction.
    pub fn is_terminator(&self) -> bool {
        matches!(self, Inst::Ret { .. } | Inst::Jump { .. })
    }

    /// Every register this instruction reads or writes, for validation.
    pub fn registers(&self) -> Vec<Reg> {
        match self {
            Inst::LoadConst { dest, .. } => vec![*dest],
            Inst::Move { dest, src } => vec![*dest, *src],
            Inst::Add { dest, lhs, rhs }
            | Inst::Sub { dest, lhs, rhs }
            | Inst::Mul { dest, lhs, rhs }
            | Inst::Div { dest, lhs, rhs }
            | Inst::Mod { dest, lhs, rhs }
            | Inst::CmpLt { dest, lhs, rhs }
            | Inst::CmpLe { dest, lhs, rhs }
            | Inst::CmpGt { dest, lhs, rhs }
            | Inst::CmpGe { dest, lhs, rhs }
            | Inst::CmpEq { dest, lhs, rhs }
            | Inst::CmpNe { dest, lhs, rhs }
            | Inst::And { dest, lhs, rhs }
            | Inst::Or { dest, lhs, rhs } => vec![*dest, *lhs, *rhs],
            Inst::Neg { dest, src } | Inst::Not { dest, src } => vec![*dest, *src],
            Inst::Jump { .. } => Vec::new(),
            Inst::JumpIfFalse { cond, .. } => vec![*cond],
            Inst::NewArray { dest, elems } => {
                let mut regs = vec![*dest];
                regs.extend(elems);
                regs
            }
            Inst::ArrayGet { dest, array, index } => vec![*dest, *array, *index],
            Inst::ArraySet {
                array,
                index,
                value,
            } => vec![*array, *index, *value],
            Inst::ArrayLen { dest, array } => vec![*dest, *array],
            Inst::Call { dest, args, .. } => {
                let mut regs = args.clone();
                regs.push(*dest);
                regs
            }
            Inst::Ret { value } => vec![*value],
        }
    }
}

impl fmt::Display for Inst {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Inst::LoadConst { dest, value } => write!(f, "load_const r{dest}, {value}"),
            Inst::Move { dest, src } => write!(f, "move       r{dest}, r{src}"),
            Inst::Add { dest, lhs, rhs } => write!(f, "add        r{dest}, r{lhs}, r{rhs}"),
            Inst::Sub { dest, lhs, rhs } => write!(f, "sub        r{dest}, r{lhs}, r{rhs}"),
            Inst::Mul { dest, lhs, rhs } => write!(f, "mul        r{dest}, r{lhs}, r{rhs}"),
            Inst::Div { dest, lhs, rhs } => write!(f, "div        r{dest}, r{lhs}, r{rhs}"),
            Inst::Mod { dest, lhs, rhs } => write!(f, "mod        r{dest}, r{lhs}, r{rhs}"),
            Inst::Neg { dest, src } => write!(f, "neg        r{dest}, r{src}"),
            Inst::Not { dest, src } => write!(f, "not        r{dest}, r{src}"),
            Inst::CmpLt { dest, lhs, rhs } => write!(f, "cmp_lt     r{dest}, r{lhs}, r{rhs}"),
            Inst::CmpLe { dest, lhs, rhs } => write!(f, "cmp_le     r{dest}, r{lhs}, r{rhs}"),
            Inst::CmpGt { dest, lhs, rhs } => write!(f, "cmp_gt     r{dest}, r{lhs}, r{rhs}"),
            Inst::CmpGe { dest, lhs, rhs } => write!(f, "cmp_ge     r{dest}, r{lhs}, r{rhs}"),
            Inst::CmpEq { dest, lhs, rhs } => write!(f, "cmp_eq     r{dest}, r{lhs}, r{rhs}"),
            Inst::CmpNe { dest, lhs, rhs } => write!(f, "cmp_ne     r{dest}, r{lhs}, r{rhs}"),
            Inst::And { dest, lhs, rhs } => write!(f, "and        r{dest}, r{lhs}, r{rhs}"),
            Inst::Or { dest, lhs, rhs } => write!(f, "or         r{dest}, r{lhs}, r{rhs}"),
            Inst::Jump { target } => write!(f, "jump       L{target}"),
            Inst::JumpIfFalse { cond, target } => write!(f, "jump_if_false r{cond}, L{target}"),
            Inst::NewArray { dest, elems } => {
                write!(f, "new_array  r{dest}, [")?;
                for (index, reg) in elems.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "r{reg}")?;
                }
                f.write_str("]")
            }
            Inst::ArrayGet { dest, array, index } => {
                write!(f, "array_get  r{dest}, r{array}, r{index}")
            }
            Inst::ArraySet {
                array,
                index,
                value,
            } => write!(f, "array_set  r{array}, r{index}, r{value}"),
            Inst::ArrayLen { dest, array } => write!(f, "array_len  r{dest}, r{array}"),
            Inst::Call { dest, callee, args } => {
                write!(f, "call       r{dest}, fn{callee}(")?;
                for (index, reg) in args.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "r{reg}")?;
                }
                f.write_str(")")
            }
            Inst::Ret { value } => write!(f, "ret        r{value}"),
        }
    }
}

/// One compiled function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    /// Number of parameters; they occupy registers `0..arity`.
    pub arity: usize,
    /// Size of the frame: the highest register the function ever touches, plus
    /// one. Registers above the temporaries in flight are reused, so this stays
    /// small.
    pub registers: u8,
    pub code: Vec<Inst>,
}

impl Function {
    pub fn new(name: impl Into<String>, arity: usize, registers: u8, code: Vec<Inst>) -> Self {
        Function {
            name: name.into(),
            arity,
            registers,
            code,
        }
    }

    /// Renders the function as readable assembly, one instruction per line.
    pub fn disassemble(&self) -> String {
        let mut out = format!(
            "fn {} ({} arg{}, {} register{})\n",
            self.name,
            self.arity,
            if self.arity == 1 { "" } else { "s" },
            self.registers,
            if self.registers == 1 { "" } else { "s" }
        );
        for (pc, inst) in self.code.iter().enumerate() {
            out.push_str(&format!("  {pc:>4}  {inst}\n"));
        }
        out
    }
}

/// A compiled program.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BytecodeProgram {
    pub functions: Vec<Function>,
    /// Index of `main` in `functions`.
    pub main: FuncId,
}

impl BytecodeProgram {
    pub fn new(functions: Vec<Function>, main: FuncId) -> Self {
        BytecodeProgram { functions, main }
    }

    pub fn function(&self, id: FuncId) -> Option<&Function> {
        self.functions.get(id)
    }

    /// Index of the function called `name`.
    pub fn index_of(&self, name: &str) -> Option<FuncId> {
        self.functions.iter().position(|f| f.name == name)
    }

    /// Total number of instructions, used by size assertions in tests.
    pub fn instruction_count(&self) -> usize {
        self.functions.iter().map(|f| f.code.len()).sum()
    }

    /// Renders every function with its name and numbered instructions.
    pub fn disassemble(&self) -> String {
        let mut out = String::new();
        for (id, function) in self.functions.iter().enumerate() {
            out.push_str(&format!("; fn{id}\n"));
            out.push_str(&function.disassemble());
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_render_as_readable_assembly() {
        let inst = Inst::Div {
            dest: 2,
            lhs: 0,
            rhs: 1,
        };
        assert_eq!(inst.to_string(), "div        r2, r0, r1");

        let call = Inst::Call {
            dest: 3,
            callee: 1,
            args: vec![0, 1],
        };
        assert_eq!(call.to_string(), "call       r3, fn1(r0, r1)");

        let array = Inst::NewArray {
            dest: 0,
            elems: vec![1, 2, 3],
        };
        assert_eq!(array.to_string(), "new_array  r0, [r1, r2, r3]");
    }

    #[test]
    fn register_operands_are_reported_for_validation() {
        assert_eq!(
            Inst::CmpLt {
                dest: 3,
                lhs: 1,
                rhs: 2
            }
            .registers(),
            vec![3, 1, 2]
        );
        assert!(Inst::Jump { target: 4 }.registers().is_empty());
        assert_eq!(Inst::Ret { value: 7 }.registers(), vec![7]);
    }

    #[test]
    fn disassembly_numbers_instructions_and_names_functions() {
        let function = Function::new(
            "half",
            2,
            3,
            vec![
                Inst::LoadConst {
                    dest: 2,
                    value: Const::Int(2),
                },
                Inst::Div {
                    dest: 2,
                    lhs: 0,
                    rhs: 2,
                },
                Inst::Ret { value: 2 },
            ],
        );
        let program = BytecodeProgram::new(vec![function], 0);
        let text = program.disassemble();

        assert!(text.contains("fn half (2 args, 3 registers)"), "{text}");
        assert!(text.contains("0  load_const r2, 2"), "{text}");
        assert!(text.contains("2  ret        r2"), "{text}");
        assert_eq!(program.instruction_count(), 3);
        assert_eq!(program.index_of("half"), Some(0));
        assert_eq!(program.index_of("nope"), None);
    }

    #[test]
    fn terminators_are_recognised() {
        assert!(Inst::Ret { value: 0 }.is_terminator());
        assert!(Inst::Jump { target: 0 }.is_terminator());
        assert!(!Inst::JumpIfFalse { cond: 0, target: 0 }.is_terminator());
        assert!(!Inst::Move { dest: 0, src: 1 }.is_terminator());
    }
}
