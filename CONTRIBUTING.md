# Contributing to Thredox

Thank you for considering contributing to **Thredox**!

## Code Standards & Hygiene

Every core crate (`crates/mc-*/src/`) enforces strict memory safety and reliability standards:

- **`#![forbid(unsafe_code)]`** is required at the crate root of every `mc-*` crate.
- **No panicking primitives in production library/binary source (`crates/mc-*/src/`):** zero `.unwrap()`, `.expect()`, `panic!()`, or `#[allow(dead_code)]`. Use explicit `Result` error propagation (`thiserror` / `anyhow`) and safe fallbacks.
- Keep commits focused, well-scoped, and accompanied by unit or integration tests where applicable.
- Use LF (`\n`) line endings for shell scripts, Dockerfiles, YAML, TOML, JSON, and systemd configs (see `.gitattributes`).

## Local Development Setup

Install the Rust stable toolchain (1.95 or newer) and the `wasm32-unknown-unknown` target (used by `plugins-examples/` and WASM integration tests):

```bash
rustup target add wasm32-unknown-unknown
```

## Pre-PR Verification Checklist

Before opening a pull request, verify all checks pass cleanly:

```bash
# 1. Formatting
cargo fmt --all -- --check
cargo fmt --manifest-path plugins-examples/Cargo.toml --all -- --check

# 2. Linting (warnings treated as errors)
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --manifest-path plugins-examples/Cargo.toml --target wasm32-unknown-unknown --all-targets -- -D warnings

# 3. Full test suite (auto-builds example WASM plugins if plugins-examples/dist/*.wasm is absent)
cargo test --workspace
```

## License

By contributing to Thredox, you agree that your contributions will be licensed under the **GNU General Public License v3.0** (`GPL-3.0-only`). See [`LICENSE`](LICENSE) for full terms.
