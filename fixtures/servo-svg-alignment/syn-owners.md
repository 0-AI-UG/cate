# Servo Syn owner alignment

This candidate combines the [Bindgen and DOM struct patch](bindgen-syn3.md),
the [Windows macro patch](windows-macros-syn3.md), and the
[Servo media and tracing patch](servo-macros-syn3.patch). Bindgen and DOM
struct select upstream Prettyplease 0.3.0 with Syn 3 support. The six Windows
macro releases keep their existing features, and each version has its own
Cargo path override. Servo Tracing explicitly enables the printing and
proc-macro features its implementation uses. Its tests compare normalized
parsed tokens using Syn instead of Prettyplease's separate AST type.

Reconstruct the isolated [Synstructure candidate](synstructure.md), resolve
the retained Synstructure lock, and collect the additional public archives
from `compose.py syn-owner-pins` in the same archive directory. Then run:

```sh
python3 -B fixtures/servo-svg-alignment/compose.py align-syn-owners \
  --out "$probe" --archives "$archives"
cargo update --workspace --manifest-path "$probe/workspace/Cargo.toml"
cargo fetch --locked --manifest-path "$probe/workspace/Cargo.toml"
cargo update --workspace --locked --offline --manifest-path "$probe/workspace/Cargo.toml"
```

For the media and tracing smoke, extract the two locked macro packages into
a private workspace and run the upstream tracing tests. Copy the
[audio macro witness](servo-media-syn-smoke.rs) into the media package and
register it as a `[[test]]` target. Enable Syn's `printing` and `proc-macro`
features in the tracing control to reproduce the shared features of the
browser graph. Apply the candidate patch to a second copy and run both
variants with `cargo test --locked --offline --workspace`. Bindgen runs
against real Clang and both variants compile the generated layout checks.
Windows macro expansion is a host check. Native Windows behavior has its
own gate.

The aligned lock removed eleven Syn 2 owners and retained thirteen. The
eight-target audit found the same Syn duplicate group and license findings
on each target as before. The [candidate report](../../reports/servo-embedding-probe/compatibility-syn-owners-summary.json)
records the remaining owners and frozen raw-log hashes.

## Completing the Syn alignment

Use `compose.py remaining-syn-pins` to identify the remaining archived
packages, and supply their exact archives alongside the earlier inputs.
Reconstruct the Synstructure and Syn-owner stages with their retained lock
at each step. Leave the audited Syn-owner lock in the replay workspace
when applying the final fixture. The final composition checks that lock's
digest before applying either patch.

```sh
python3 -B fixtures/servo-svg-alignment/compose.py align-remaining-syn \
  --out "$probe" --archives "$archives"
cargo update --workspace --offline --manifest-path "$probe/workspace/Cargo.toml"
cargo update --workspace --locked --offline --manifest-path "$probe/workspace/Cargo.toml"
```

The final lock drops Syn 2.0.119 and uses only Syn 3.0.10. The independent
replay reproduced the lockfile and 53 patched source trees. The frozen
eight-target audit found zero ban errors, ban warnings, or duplicate
groups. The same license findings remain.
[Final audit](../../reports/servo-embedding-probe/compatibility-syn-final-summary.json)
[Diplomat and JNI fixture](diplomat-jni-syn3.md)
[Independent derive fixture](independent-derives-syn3.md)
