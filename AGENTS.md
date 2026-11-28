# Project notes

freecode reads this file before every change. Add anything it should always
remember about this project.

## Verified Mini-Language: **Veri** (Rust)

A Lean-inspired mini language with linear ownership, refinement types +
`requires`/`ensures` contracts discharged by Z3, and a register bytecode VM.

- Plain binary + library crate at the workspace root: `Cargo.toml`, `src/`,
  `tests/`, `examples/`.
- Modules: `lexer`, `ast`, `parser`, `diagnostic`, `source` (Milestone 1);
  `types`, `ownership` (Milestone 2); `verifier` (Milestone 3); `bytecode`,
  `compiler`, `vm` plus the `run`/`disasm` CLI commands (Milestone 4).
- The `check` pipeline is: parse -> `Signatures::collect` ->
  `types::check_calls` -> `ownership::check` -> `verifier::verify`. Keep new
  passes out of `main.rs` by extending that list in one place. Verification only
  runs once the earlier passes are error-free, so unbound names never turn into
  a wall of unprovable obligations. `check_program` in `main.rs` owns this
  pipeline, so `check`, `run` and `disasm` can never diverge.
- Ownership rules: `Int`/`Bool` are Copy (refinements keep the base class),
  `Array<T>` is Move. Declarations and shadowing are per-scope
  (`Environment::lookup_current_scope`); joins use `Environment::join`, where
  moved wins over initialised. Branches that always return do not constrain the
  join. `while` bodies are checked twice so second-iteration moves are caught.
- Type errors are reported by the ownership pass (`E0305`-`E0309`) because it
  already infers every operand; `types::check_calls` only reports unknown
  functions and arity, so nothing is reported twice.
- When a subexpression fails to type it returns `Type::Error`; never report a
  follow-on type error for `Type::Error` or users get cascades.
- Toolchain: Rust stable at `~/.cargo/bin` (sourced from `~/.bashrc` and
  `~/.profile`); clippy and rustfmt components installed.
- **Z3 setup matters.** The bundled/vendored build needs > 2 GB and gets OOM
  killed on this VM. Z3 4.13.4 (official release, min supported by `z3-sys`) is
  installed to `/usr/local` *and* copied to `/usr/lib/x86_64-linux-gnu` +
  `/usr/include`, with the Debian `libz3-4`/`libz3-dev` 4.8 packages purged so
  the loader and linker find 4.13.4. `z3 = { version = "0.25" }` (no features).
- Diagnostics use stable codes: `E000x` lexer, `E010x` parser, `E020x` types,
  `E030x` ownership, `E04xx` verifier. Add new codes to the README table.
- Verifier model (Milestone 3): every obligation is proved by asserting its
  negation, so `unsat` = proved, `sat` = counterexample from the model
  (`E0401`-`E0406`). `Int` is a mathematical integer: division truncates, so
  `a / b * b == a` is not a valid postcondition. Arrays are length + abstract
  element terms, except literals indexed by a constant. Branch guards are
  assumed inside each branch, dropped at the join, and anything the branches
  disagree about is havoced. `while` is one guarded iteration then havoc (no
  invariants). `Flow` tracks whether a block returns so early returns make the
  rest of the block unreachable — without that, `if x < 0 { return 0; }` gave
  false positives. Anything outside the fragment becomes a fresh constant, so
  it fails loudly instead of passing silently.
- `z3` 0.25 uses a thread-local context: `Int::new_const`, `Int::from_i64`,
  `Bool::from_bool`, `Solver::new()`, `model.eval(&term, true)` (completion, so
  unconstrained values still print concrete numbers).
- Compiler/VM notes (Milestone 4): a register frame is `u8`-sized and
  `Inst` operands are registers. **A binary/unary/index/len destination must be a
  freshly allocated register** — never reuse an operand, because operands may be
  pinned locals (`n > 0` once clobbered `n`). **`release` must not pool a pinned
  register**: parameters and `let` locals are pinned for the whole function, or
  `fact(n - 1)` loses `n`. Locals are pinned by *register*, not just by name.
  The VM has no bounds/zero checks on the verified path (Z3 proved them) but
  still returns `VmError` rather than panicking, and enforces a step limit and
  `MAX_DEPTH`. `veri run` prints `main`'s value and always exits 0 on success.
- `examples/loops.veri` returns 20 and `examples/spec.veri` returns 10
  (`get_element(nums, 1)` is 20, then `safe_div(20, 2)`); `verified.veri`
  returns 36.
- Checks before finishing work: `cargo test`, `cargo clippy --all-targets --
  -D warnings`, `cargo fmt --check`.
- Example programs live in `examples/*.veri`; `examples/spec.veri` is the
  canonical target program from the specification and must always parse.
