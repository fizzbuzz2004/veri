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
| 3 | Z3 refinement and contract verifier | pending |
| 4 | Bytecode compiler, register VM, CLI | pending |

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
cargo run -- check <file>    # lex, parse, type-check calls, ownership
```

## Layout

| Path | Purpose |
| --- | --- |
| `src/lexer.rs` | hand-written scanner, tokens with byte spans |
| `src/ast.rs` | expression, statement, type and function nodes |
| `src/parser.rs` | recursive descent with a Pratt expression core |
| `src/types.rs` | signatures and expression type inference |
| `src/ownership.rs` | linear ownership / move checker |
| `src/diagnostic.rs` | `ariadne` reports, stable error codes |
| `src/source.rs` | spans, file ids, line/column mapping |
| `examples/` | sample programs |
| `tests/frontend.rs` | end-to-end front-end and CLI tests |
| `tests/ownership.rs` | end-to-end move checker tests |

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
