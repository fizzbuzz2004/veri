# Project notes

freecode reads this file before every change. Add anything it should always remember about this project.

## Verified Mini-Language (Rust)

- Language name: **Veri** — Lean-inspired mini language: linear ownership (move-only `Array<Int>`),
  refinement types + `requires`/`ensures` contracts discharged by Z3, register bytecode VM.
- Crate is a plain binary crate at the workspace root (`Cargo.toml`, `src/`, `tests/`, `examples/`).
- Modules: `lexer`, `ast`, `parser`, `types` (type checker), `ownership`, `verifier`, `bytecode`,
  `compiler`, `vm`, `diagnostics`, `main` (CLI: `run`, `check`, `disasm`).
- Toolchain: Rust stable installed via rustup at `~/.cargo/bin` (PATH needs `$HOME/.cargo/bin`).
  System `libz3.so.4` exists but has no headers, so the `z3` crate builds its own bundled
  libz3 via its `bundled` feature (`z3 = { version = "0.12", features = ["bundled"] }`).
- Builds/tests: `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`.
- Example programs live in `examples/*.veri`.
