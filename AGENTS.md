# Working on Cate's Rust rewrite

Read [coding guidelines](docs/coding-guidelines.md) before writing, reviewing or
refactoring code. Surface assumptions, make surgical changes and define a
verifiable outcome. Read the relevant sections of the canonical
[architecture](docs/architecture.md) and [Rust design](docs/rust-rewrite.md).
Change the architecture before changing its rules.

Use parallel subagents for independent
[rewrite workstreams](docs/rust-rewrite.md#parallel-implementation-and-native-acceptance-queue).
Give each lane its own modules and fixtures. Coordinate shared contracts and
composition through one integration owner, and queue heavy builds on the shared Mac.

This is one Cargo workspace at the repository root. Keep dependencies, lints,
version, Cargo.lock and the pinned toolchain here. Features are modules within
the existing crates; do not create a crate per feature.

- The runtime owns workspace work. Client/shell code never links cate-engine.
- Model and protocol are pure. Client core contains no UI or native I/O.
- The desktop launches the isolated browser host; it never links Servo.
- Depend on public interfaces. Keep modules private with narrow exports.
- Composition roots wire explicit ports; no global application singleton.
- Views ask, sessions act. Resource operations are explicit.
- Ask declared client features; do not branch on platform/transport in shared code.
- cate-test-support is a dev-dependency only. xtask is never an application dependency.
- Inject all data paths. Tests/dev runs use isolated roots and endpoints. Never
  mutate HOME or use real account state, release installations or credentials.
- Do not invent success for pending integrations. Native tests need real native
  surfaces; unimplemented gates fail. Keep docs/setup-status.md current.

Use `cargo xtask setup`, `doctor`, `check`, `test`, `build` and `build-engine`.
Run `cargo fmt --all` after Rust edits. The `check` task includes the resolved
normal/build dependency graph and cargo-deny against the pinned advisory snapshot.
Never ignore a failed tool fetch or security check.

Keep the legacy test inventory in fixtures/coverage/workflows.json. New coverage
must reference real tests; retain explicit pending entries until replaced or
excluded by the documented product scope. Scenario-level extraction is unfinished.

Pin assets with source URLs, digests and license files. Generate outputs under
target/, keep diagnostics under reports/, and never add secrets. Update CHANGELOG.md
before bumping/tagging a release. Product version belongs in workspace.package;
protocol compatibility belongs in cate-protocol.
