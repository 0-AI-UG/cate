# Independent Syn 3 macro alignment

The [candidate patch](independent-derives-syn3.patch) migrates nine
proc-macro packages from the retained Servo Syn owners lock to Syn 3.0.10.
The archived inputs and their SHA-256 hashes are recorded in the
[pin manifest](../../reports/servo-embedding-probe/compatibility-syn-derives-pins.json).
Keep the published archives separate from their extracted sources.

For a private smoke workspace, extract the pinned packages into
`$probe/sources/<name>-<version>`, then seed `$probe/Cargo.lock` with
`compatibility-syn-owners-candidate.Cargo.lock`. Register each of the
nine source directories under its package name in `[patch.crates-io]`.
Use a standalone workspace with resolver 3, a Rust 2024 fixture package,
and these test dependencies:

```toml
[dev-dependencies]
arg_enum_proc_macro = "=0.3.4"
equator = "=0.4.2"
interpolate_name = "=0.2.4"
jiff = { version = "=0.2.46", features = ["static-tz"], default-features = false }
jiff-static = { version = "=0.2.46", features = ["tzdb"] }
num-derive = "=0.4.2"
num-traits = "=0.2.19"
num_enum = "=0.7.6"
phf = { version = "=0.14.0", features = ["macros"] }
rtsan-standalone-macros = "=0.3.0"
zeroize = { version = "=1.9.2", features = ["derive"] }
```

Copy [the smoke source](independent-derives-syn-smoke.rs) to
`$probe/src/lib.rs`. Resolve and fetch the fixture lock, then run
`cargo test --locked --offline --manifest-path "$probe/Cargo.toml"`.
Apply the patch with `patch --batch --fuzz=0 -p1` from the sources directory
of a second copy and repeat the same test. Use a private Cargo home.

The fixture exercises enum aliases and numeric conversion, generated test
names and comparison reporting, PHF lookup, timezone resolution from the
bundled database, and zeroization field selection. A local observer checks
the realtime macro's generated callback and guard ordering. The native
sanitizer has its own runtime gate.

Both fixture variants passed all six tests on Apple Silicon. The aligned
fixture lock contains only Syn 3.0.10.
[Syn 2 control](../../reports/servo-embedding-probe/compatibility-syn-derives-control-tests.log) ·
[Syn 3 run](../../reports/servo-embedding-probe/compatibility-syn-derives-aligned-tests.log)
