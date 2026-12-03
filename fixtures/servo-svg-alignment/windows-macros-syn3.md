# Windows macro Syn alignment

The isolated patch pins all six Windows `implement` and `interface` macro
versions from the retained Synstructure candidate to Syn 3.0.10. Their
existing parsing, printing, derive and clone features are preserved. Use
distinct patch table keys with the existing crate name in `package` so Cargo
can retain all three versions of each macro. [Candidate lock](../../reports/servo-embedding-probe/compatibility-synstructure-candidate.Cargo.lock)

| Package | Versions |
| --- | --- |
| `windows-implement` | `0.57.0`, `0.58.0`, `0.60.2` |
| `windows-interface` | `0.57.0`, `0.58.0`, `0.59.3` |

Use the pinned Rust toolchain, the six `.crate` archives and a populated
private Cargo cache under `target/`. The smoke runner checks the lock and
source hashes, resolves each isolated workspace, and builds all six macros
against each Syn version.

```sh
python3 -B fixtures/servo-svg-alignment/run-windows-macros-smoke.py \
  --out "$probe" --archives "$archives" --cargo-home "$cargo_home"
```

The host compares the compiler expansions of a COM interface, an inherited
interface, and a generic implementation across the three version pairs. The
pinned compiler's expansion mode reports the absent native `windows_core`
dependency, and the fixture requires identical generated tokens and rejects
any other diagnostic error. Native COM behavior and the full frozen
candidate audit remain separate acceptance checks.
[Host expansion evidence](../../reports/servo-embedding-probe/compatibility-windows-syn-expansion.json)
