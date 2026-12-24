# Contributing to Cate

[`docs/architecture.md`](docs/architecture.md) says where code belongs and
which rules always hold. What Cate does is defined by its tests, so there are
no other documents to read or to update.

## Setup

Install Git, [rustup](https://rustup.rs/) and the native compiler. The checkout
pins Rust itself in `rust-toolchain.toml`.

- **macOS:** Command Line Tools (`xcode-select --install`) are enough for the
  engine. The desktop and iOS need full Xcode. Select it for one command with
  `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`.
- **Windows:** Visual Studio Build Tools with C++ and a Windows SDK, the
  `x86_64-pc-windows-msvc` toolchain, and a developer shell.
- **Linux:** the distribution's C/C++ build tools, linker and pkg-config.

Then:

```sh
cargo xtask setup      # locked sources, cargo-deny, pinned advisories, assets
cargo xtask doctor     # what is missing; --native and --mobile check more
```

`cargo xtask help` lists every task. A task that is not implemented fails and
says so.

## Making changes

```sh
cargo fmt --all
cargo xtask check      # fmt, clippy, crate directions, assets, cargo-deny
cargo xtask test       # everything that needs no window
```

- Pin every behaviour you add or change with a test that fails without it.
- Run one target with its fixture engine with `cargo xtask test --package
  <name> --test <target> -- <filter>`. A plain `cargo test -p <name>` is enough
  for crates that start no engine.
- Do not use `--all-features`: the `e2e` feature builds the test driver into
  the desktop, and the production check rejects it.
- Commit `Cargo.lock` with a dependency change and review the graph for every
  target in `config/release.json`. Tool and advisory pins are in
  `config/tools.json`; to refresh the advisories, set a reviewed upstream
  revision there, then run setup and check. Never ignore a failed fetch or
  security check.
- Add a line to `CHANGELOG.md` for what people will notice.

## Running Cate

```sh
cargo xtask dev --headless --fresh          # the engine with a throwaway project
cargo xtask dev --native --fresh --trust    # the macOS app, throwaway data
cargo xtask dev --native --profile --watch  # keeps its state, restarts on change
cargo xtask stop-dev --run <id>
cargo xtask clean --run <id>                # 00000000 is the kept profile
```

Runs keep all their data in `target/dev/<id>` and never touch `~/.cate`. The
checkout path must be short enough for a Unix socket below it.
`CATE_DESKTOP_DEV_SHOW=settings:agents` (or `palette`, `whats-new`) opens that
view at the start, for a screenshot without input.

Browser pages and PDFs need a built browser host and viewer in
`target/servo-dev-stage-v5` and `target/pdf-dev-stage`, or at the absolute
paths in `CATE_DEV_SERVO_STAGE` and `CATE_DEV_PDF_STAGE`.
[How to build the host](fixtures/servo-svg-alignment/README.md#rebuilding-the-browser-host).

## Native tests

- `cargo xtask test-e2e [--filter driver::<test>]` runs the real app on macOS
  behind your windows. It takes neither focus nor pointer nor clipboard. A
  failure keeps the accessibility tree (`tree.txt`), an image and the log in
  the directory its message names; read the tree first.
- `cargo xtask test-native --<probe> <signed app>` runs the older probes. They
  still send real input and break the rule that no test needs focus, so they
  are being replaced by driver tests. Add none, and run one only when whoever
  uses the Mac agrees.
- `cargo xtask test-installed-agents` runs pinned agent CLIs against a local
  model. [How to prepare them](fixtures/agents/README.md).

## Debugging

- Every task writes `reports/last-task.json`; the next one replaces it. Keep
  workspace content, tokens and account files out of reports.
- `cargo build --profile profiling` keeps symbols in an optimized build.
- `cargo xtask coverage --package <name>` and `cargo xtask perf` write to
  `reports/`.
- "built without the native-ui feature" means another build replaced the test
  app in your target directory. Build it again with
  `--features e2e,native-ui`.

## Releases

1. Before bumping or tagging a version, add its complete entry to
   `CHANGELOG.md`: version, date, summary and the changes people notice by
   category. The app shows it as What's New.
2. Set the version in `workspace.package`. Raise `COMPATIBILITY_VERSION` in
   `cate-protocol` when the wire format changes, not for a release.
3. `cargo xtask package --output-root <private dir under target/>
   --derive-build-id` builds a macOS candidate from a clean commit. It is
   signed for testing only.
4. Sign the engine archive and its feed offline: sign the exact
   `*.signing-input` bytes and put the raw 64-byte signature next to them as
   `archive.sig` and `feed.sig`. The production key never enters the checkout
   or CI.
5. Sign nested code first (`Contents/Helpers/cate-bonjour`, the XPC service,
   the browser host), then the app, all with the same Developer ID and the
   hardened runtime. Notarize and staple it. Signing changes the app's code
   hash, so create its update archive afterwards with
   `cargo xtask desktop-app-update archive`.
6. `cargo xtask release-gate <candidate>` lists what is still missing and
   fails until everything passes.
7. Try by hand in the signed app what no test can check without taking the
   focus:
   - With VoiceOver on, press a button with Control-Option-Space.
   - Type in an Editor, switch to another app and back, and type on.

## License

By contributing, you agree that your contributions will be licensed under the
[MIT License](LICENSE).
