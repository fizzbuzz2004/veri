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
| 2 | Ownership / move checker | pending |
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
cargo run -- check <file>    # lex + parse (+ later: ownership, verification)
```

## Layout

| Path | Purpose |
| --- | --- |
| `src/lexer.rs` | hand-written scanner, tokens with byte spans |
| `src/ast.rs` | expression, statement, type and function nodes |
| `src/parser.rs` | recursive descent with a Pratt expression core |
| `src/diagnostic.rs` | `ariadne` reports, stable error codes |
| `src/source.rs` | spans, file ids, line/column mapping |
| `examples/` | sample programs |
| `tests/frontend.rs` | end-to-end front-end and CLI tests |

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
