# Project notes

freecode reads this file before every change. Add anything it should always
remember about this project.

## Verified Mini-Language: **Veri** (Rust)

A Lean-inspired mini language with linear ownership, refinement types +
`requires`/`ensures` contracts discharged by Z3, and a register bytecode VM.

- Plain binary + library crate at the workspace root: `Cargo.toml`, `src/`,
  `tests/`, `examples/`.
- Modules: `lexer`, `ast`, `parser`, `diagnostic`, `source` (Milestone 1);
  `types`, `ownership` (Milestone 2); Milestone 3 adds `verifier`, Milestone 4
  `bytecode`, `compiler`, `vm` and the `run`/`disasm` CLI commands.
- The `check` pipeline is: parse -> `Signatures::collect` ->
  `types::check_calls` -> `ownership::check`. Keep new passes out of `main.rs`
  by extending that list in one place.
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
- `[lints.cargo] unused_dependencies = "allow"` exists because `z3` is linked
  from Milestone 1 (to verify the native dependency early) but first used in
  Milestone 3. Remove it once the verifier uses `z3`.
- Checks before finishing work: `cargo test`, `cargo clippy --all-targets --
  -D warnings`, `cargo fmt --check`.
- Example programs live in `examples/*.veri`; `examples/spec.veri` is the
  canonical target program from the specification and must always parse.
