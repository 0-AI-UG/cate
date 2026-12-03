# Cate — native Rust rewrite

This branch contains the bootstrap for Cate's native Rust implementation. It is
based on `origin/main` at `4ccb5120f4e92b869bfad79887470033a30c3a4b`.
The architecture and Rust design were carried over from the original working
checkout, including their uncommitted edits. The current TypeScript application
remains in the sibling `cate` checkout and in Git history.

[Architecture](docs/architecture.md) defines behavior and ownership.
[Implementation design](docs/rust-rewrite.md) defines the Rust crates, technology
choices and development/test contracts. [Setup status](docs/setup-status.md)
distinguishes working bootstrap tooling from pending product integrations.

## Quick start

Install [rustup](https://rustup.rs/) and the native compiler for your platform.
The checked-in `rust-toolchain.toml` pins Rust, rustfmt, clippy and LLVM tools.
Normal builds and the application do not use Node.

```sh
# If Rust was just installed, load its environment in this terminal:
. "$HOME/.cargo/env"
cargo xtask setup
cargo xtask doctor
cargo xtask check
cargo xtask test
cargo xtask build-engine
cargo run --locked -p cate-cli -- version --json
```

`setup` fetches locked sources, installs pinned cargo-deny if needed, prepares the
pinned RustSec snapshot and verifies the asset manifest. It does not install
native SDKs or fetch unpinned viewer assets. `build` compiles the workspace
scaffold. On Unix, the engine serves local documents with explicit paths:

```sh
cargo run --locked -p cate-engine -- serve /absolute/project --data-root /absolute/private/data
```

Keep the private data directory outside the project. The foreground process
announces local readiness as JSON and stops cleanly on SIGINT/SIGTERM. Document
edits support the registered stateless Surface/Canvas types. Documents containing
unregistered resource types remain readable, and unsupported edits fail explicitly.
Native session ownership, full domain startup and network sharing remain pending.

Machine adapters can run `cate-engine bridge ROOT --data-root PATH` to carry the
same protocol over stdin/stdout. The bridge reuses an existing local engine or
starts this build in a separate OS session. New engines stop after 30 seconds
without admitted clients; `--idle-timeout-seconds` sets a different grace. SSH/WSL
installation and host integration remain pending.

See [development](docs/development.md), [platform setup](docs/platform-setup.md),
[debugging and failure artifacts](docs/debugging.md), and [contributing](CONTRIBUTING.md).
