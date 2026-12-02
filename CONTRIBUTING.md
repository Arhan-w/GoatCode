# Contributing to Ibex (GoatCode)

Thanks for helping build **Ibex**! Both the **native Rust core** (`rust/`) and the **TypeScript/Bun runtime** (`src/`) are tested in CI.

## Prerequisites

- **Rust** (stable, 1.80+) — for `ibex` / `goat` native binaries
- **Bun** (1.1+) — for the TypeScript runtime and test suite

## Local Setup

```bash
git clone https://github.com/Arhan-w/GoatCode.git
cd GoatCode

# Rust
cargo test --manifest-path rust/Cargo.toml
cargo build --release --manifest-path rust/Cargo.toml

# TypeScript
bun install
bun x tsc --noEmit
bun test --timeout 30000
```

## Pull Request Guidelines

1. Keep PRs focused and include tests (`cargo test` and/or `bun test`).
2. Never commit API keys, credentials, or `rust/target/` build artifacts.
3. Ensure `cargo test --manifest-path rust/Cargo.toml`, `bun x tsc --noEmit`, and `bun test` all pass before submitting.
