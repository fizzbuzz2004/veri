# Veri

A tiny, Lean-inspired language that proves its own safety before running.
Programs are checked for **linear ownership** (use after move), **refinement
types and contracts** (discharged with Z3), then compiled to **register
bytecode** and executed by a small VM.

```text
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
```

## Status

| Milestone | Scope | Status |
| --- | --- | --- |
| 1 | Lexer, AST, parser, diagnostics | done |
| 2 | Ownership / move checker | done |
| 3 | Z3 refinement and contract verifier | done |
| 4 | Bytecode compiler, register VM, CLI | done |

## Language

- `Int` — 64-bit signed integer (Copy)
- `Bool` — `true` / `false` (Copy)
- `Array<Int>` — heap allocated, move only
- `{ x: Int | predicate }` — refinement type
- `requires` / `ensures` — function contracts
- `let`, assignment, `if` / `else`, `while`, `return`
- `len(a)`, `a[i]`, integer and boolean operators, `[1, 2, 3]` literals

## Ownership

`Int` and `Bool` are `Copy`; `Array<Int>` is move-only.

```text
let nums = [10, 20, 30];
let a = head(nums);   // `nums` moved here
let b = head(nums);   // error[E0301]: `nums` is used after it was moved
```

Branches are joined conservatively: a value is usable after an `if` only when
it is usable on every path that reaches the join, so a branch that always
`return`s does not block the remaining path. A `while` body is checked twice
because it may run twice, and assigning a fresh value to a moved binding makes
it usable again.

## Verification

Every obligation is checked by asserting its negation in Z3: `unsat` means the
obligation holds on every path that reaches it, `sat` produces a concrete
counterexample in the diagnostic.

```text
fn risky(a: Int, b: Int) -> Int {
    return a / b;
}
```

```text
error[E0401]: the divisor of `/` may be zero
  note: counterexample: b = 0
```

Proved automatically:

| Obligation | Code |
| --- | --- |
| divisor of `/` or `%` is non-zero | `E0401` |
| `0 <= i < len(a)` for `a[i]` | `E0402` |
| callee `requires` at a call site | `E0403` |
| argument matches its parameter refinement | `E0404` |
| `ensures` on every `return` | `E0405` |
| returned value matches the return refinement | `E0406` |

`Int` is a mathematical integer here, so division truncates and `a / b * b == a`
is *not* valid. An array is modelled by its length plus abstract element terms:
bounds are exact, but element values are only known for array literals indexed
by a constant. Branch guards are assumed inside each branch and dropped at the
join, where anything the branches disagree about is havoced; `while` bodies are
checked once under the guard and then havoced, since there are no invariants.
Early `return`s mark the rest of a block unreachable, so `if x < 0 { return 0; }`
correctly makes `x >= 0` available afterwards.

## Building

The `z3` crate links the native solver. This workspace has Z3 4.13.4 installed
at `/usr/local` (`libz3.so` plus headers); the `bundled`/`vendored` build
features need more memory than the VM provides, so they are off by default.

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo run -- check examples/spec.veri
```

## Usage

```sh
cargo run -- check  <file>   # lex, parse, type-check, ownership, verify
cargo run -- run    <file>   # the above, then compile and execute `main`
cargo run -- disasm <file>   # the above, then print the bytecode
```

`run` and `disasm` share the whole front half with `check`, so neither can
execute a program that `check` would reject. `run` prints `main`'s result and
exits 0 on success.

## Bytecode and the VM

The compiler lowers the verified AST to a register machine: each function owns a
flat window of registers and instructions name their operands, so the VM keeps
no operand stack. A frame is one `Vec<Value>` plus a program counter.

```text
fn safe_div (2 args, 2 registers)
     0  div        r0, r0, r1
     1  ret        r0
```

| Stage | Responsibility |
| --- | --- |
| `compiler` | expression lowering, register allocation, label patching |
| `bytecode` | instruction set, function/program containers, disassembly |
| `vm` | frame stack, execution loop, values |

Two allocation rules matter and are both covered by tests:

- **Temporaries are reused.** Freed registers go back to a pool, so a long
  sequence of statements stays inside a handful of registers.
- **Locals are pinned.** Parameters and `let` bindings never return to the pool,
  so an expression like `n > 0` cannot overwrite `n`.

Nested calls do not consume host stack: `Call` pushes a frame and `Ret` pops one
inside a single loop, bounded by `MAX_DEPTH` and a step limit. That keeps
`fact(6)` correct and stops a runaway loop from hanging the process.

**No runtime bounds or zero-divisor checks on the verified path.** The verifier
already proved every index in bounds and every divisor non-zero, so the VM does
not pay for those tests. It stays total anyway: a hand-built program that
divides by zero or reads out of bounds gets a `VmError`, never a panic.

## Layout

| Path | Purpose |
| --- | --- |
| `src/lexer.rs` | hand-written scanner, tokens with byte spans |
| `src/ast.rs` | expression, statement, type and function nodes |
| `src/parser.rs` | recursive descent with a Pratt expression core |
| `src/types.rs` | signatures and expression type inference |
| `src/ownership.rs` | linear ownership / move checker |
| `src/verifier.rs` | refinement and contract verifier (Z3) |
| `src/bytecode.rs` | register instruction set and disassembly |
| `src/compiler.rs` | AST -> bytecode, register allocation |
| `src/vm.rs` | register-based virtual machine |
| `src/diagnostic.rs` | `ariadne` reports, stable error codes |
| `src/source.rs` | spans, file ids, line/column mapping |
| `examples/` | sample programs |
| `tests/frontend.rs` | end-to-end front-end and CLI tests |
| `tests/ownership.rs` | end-to-end move checker tests |
| `tests/verification.rs` | end-to-end verifier and counterexample tests |
| `tests/execution.rs` | compiler, VM and `run` / `disasm` tests |

## Error codes

| Code | Meaning |
| --- | --- |
| `E0001` | invalid character |
| `E0002` | unterminated block comment |
| `E0003` | integer literal out of range |
| `E0100` | unexpected token |
| `E0101` | expected token |
| `E0102` | unknown type |
| `E0103` | wrong `len` arity |
| `E0104` | missing return type |
| `E0201` | duplicate function |
| `E0202` | unknown function |
| `E0203` | wrong number of arguments |
| `E0301` | use after move |
| `E0302` | uninitialised or unknown variable |
| `E0303` | duplicate binding in one scope |
| `E0305` | argument type mismatch |
| `E0306` | binding type mismatch |
| `E0307` | return type mismatch |
| `E0308` | assignment type mismatch |
| `E0309` | operand type mismatch |
| `E0401` | divisor may be zero |
| `E0402` | index may be out of bounds |
| `E0403` | `requires` may not hold at a call |
| `E0404` | argument may not satisfy its refinement |
| `E0405` | `ensures` may not hold |
| `E0406` | returned value may not satisfy its refinement |
