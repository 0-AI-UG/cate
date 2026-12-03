# Contributing

Read [AGENTS.md](AGENTS.md), [architecture](docs/architecture.md) and the
[Rust implementation design](docs/rust-rewrite.md) before changing ownership or
crate boundaries. Use explicit ports, small public interfaces and modules within
the existing crates.

1. Install prerequisites from [platform setup](docs/platform-setup.md).
2. Run `cargo xtask setup` and `cargo xtask doctor`.
3. Change the owning crate, tests and documentation together.
4. Run `cargo fmt --all`, `cargo xtask check` and `cargo xtask test`.
5. Include relevant [failure artifacts](docs/debugging.md) for failures.

Commit Cargo.lock updates and review the graph for every shipping target.
Dependency pins live at the root; tool and advisory pins are in config/tools.json.
To review a RustSec refresh, select a dated upstream revision, update that file,
run setup/check and commit the pin. Check never silently advances the snapshot.

Native integration, packaging, provider, fuzz and performance suites are separate
from headless correctness. They are pending, not passing. See
[setup status](docs/setup-status.md) before claiming coverage or release readiness.
