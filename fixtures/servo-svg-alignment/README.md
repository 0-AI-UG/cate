# Servo SVG dependency alignment

This source review prepares an isolated manifest patch for Servo 0.8.0. It
aligns all four Resvg consumers to the Resvg 0.50.0 already present in the
desktop graph. The tool verifies the recorded candidate lock, each published
crate archive and its Servo revision, and the license records. It preserves each
consumer's dependency features.

Provide the published `servo-malloc-size-of-0.8.0`, `servo-net-0.8.0`,
`servo-net-traits-0.8.0`, and `servo-script-0.8.0` crate archives in one
directory. Fetch the `LICENSE` from Servo revision
`4e136d8ef31b7c4748fbfac606ca463f3efd7537` into a local file. The fixture
prints the archive source URLs and hashes as evidence. [Pinned Servo license](https://raw.githubusercontent.com/servo/servo/4e136d8ef31b7c4748fbfac606ca463f3efd7537/LICENSE)

```sh
python3 -B fixtures/servo-svg-alignment/review.py \
  --lock reports/servo-embedding-probe/compatibility-workspace-icu21.Cargo.lock \
  --archives target/servo-svg-archives \
  --servo-license target/servo-embedding-probe/LICENSE.servo \
  --patch reports/servo-embedding-probe/compatibility-svg-alignment.patch
```

An isolated Cargo resolution against the recorded ICU 2.1 candidate removed
Resvg 0.48.1, Usvg 0.48.1, and Harfrust 0.12.0. The lock shrank from 1,047
package records to 1,044, and a locked offline replay made zero changes.
Glifo 0.3.0 brings in Skrifa 0.44.0 and Read Fonts 0.41.0 through
Vello CPU 0.2.0. Servo Canvas and Servo Malloc Size Of both use Vello CPU.
[Resolver evidence](../../reports/servo-embedding-probe/compatibility-svg-lock-replay.json)
[Aligned lock](../../reports/servo-embedding-probe/compatibility-workspace-icu21-svg.Cargo.lock)

To replay the resolution, copy the Cargo workspace to a private directory and
seed it with the recorded ICU 2.1 lock. Add Servo 0.8.0 to the copied browser
manifest with default features disabled and `baked-in-resources` enabled.
Apply the recorded FreeType and ICU 2.1 control patches to that workspace.
Extract the checksum-pinned source archives listed in the resolver evidence to a
sibling directory, apply the SQLite and URL pattern candidate patch, and add
their `[patch.crates-io]` entries to the copied root manifest. Keep Servo Net
Traits on its registry source for the baseline pass. Run
`cargo update --workspace` with a private Cargo home. Apply the SVG alignment
patch to the sources, add the Servo Net Traits path patch, and run the same
command again. Verify the aligned result with
`cargo update --workspace --locked --offline`.

The source review found no calls to the bounding-box APIs whose return
types changed in Usvg 0.50.0. Servo's SVG image cache constructs its options
with a defaults tail and explicitly rejects external string image references.
Keep those choices when compiling the candidate. Run the Servo image-cache
fixtures and exercise an actual offscreen SVG with text before adopting the
patch. A passing full-workspace policy audit and browser frame remain release
gates. [Resvg 0.50.0 release notes](https://github.com/linebender/resvg/blob/v0.50.0/CHANGELOG.md#0500---2026-11-11)

## Vello CPU and Glifo alignment

The [resolver-only patch](vello-cpu-0.4.patch) pins both Vello CPU consumers to
0.4.0 and retains their `multithreading` feature. A fresh resolution matched the
recorded SVG baseline byte for byte before applying this patch. The aligned
lock selected Glifo 0.5.0 and Vello Common 0.4.0, leaving Skrifa 0.49.0 and
Read Fonts 0.46.0 as the only versions of those two packages. The package count
fell from 1,044 to 1,043 and the count of package names with duplicate versions
fell from 68 to 66. Fearless SIMD updated to 1.2.0 and added its macros crate.
[Resolution evidence and source pins](../../reports/servo-embedding-probe/compatibility-font-lock-replay.json)
[Font-aligned lock](../../reports/servo-embedding-probe/compatibility-workspace-icu21-svg-font.Cargo.lock)

To reproduce, reconstruct the SVG-aligned workspace above and seed its lock
from the SVG-aligned lock. Verify the Servo Canvas 0.8.0 archive against the
recorded checksum and extract it beside the other Servo sources. Apply
`vello-cpu-0.4.patch` to the source directory with `patch --fuzz=0 -p1`. Add
`servo-canvas = { path = "../servo-src/servo-canvas-0.8.0" }` to the copied
workspace's `[patch.crates-io]` table. Run `cargo update --workspace` using the
private Cargo home. The subsequent `cargo update --workspace --locked --offline`
and `cargo metadata --locked --offline --no-deps --format-version 1` left the
lock byte for byte unchanged.

The [Canvas source patch](vello-cpu-0.4-canvas.patch) clones the rendered
pixmap, passes premultiplied RGBA8 snapshot bytes and explicit pixel metadata
to Vello Common 0.4.0, and retains alpha multiplication for CPU pixmap paints.
It handles Glifo 0.5.0 fill and stroke errors at debug level so a skipped
glyph leaves the rest of the run available.

Verify the [Servo Canvas 0.8.0 archive](https://static.crates.io/crates/servo-canvas/servo-canvas-0.8.0.crate)
against SHA-256 `318945d504987838d404bb7dce122e0ad17afeaf02ebd3d3a3167b739b73db7d`.
Apply the source patch after the Vello manifest patch in the isolated Servo
source directory. The replay applied and reversed the source patch with zero
fuzz. Pinned rustfmt parsed the patched file. [Archive pins and replay log](../../reports/servo-embedding-probe/compatibility-canvas-source-port.log)

```sh
patch --batch --fuzz=0 -p1 -d "$servo_sources" < fixtures/servo-svg-alignment/vello-cpu-0.4-canvas.patch
```

The frozen cargo-deny 0.21.0 audit used the existing workspace policy and
pinned advisory snapshot. All 977 registry archives matched the checksums in
the unchanged font-aligned lock. The advisory and source checks passed. Bans
and licenses checks exited 6 on every release target.

| Release targets | Duplicate diagnostics | License rejection diagnostics |
| --- | ---: | ---: |
| macOS arm64 and x86-64 | 43 each | 94 each |
| iOS arm64, iOS Simulator arm64 and iOS x86-64 | 30 each | 94 each |
| Linux arm64 and x86-64 | 28 each | 94 each |
| Windows x86-64 | 25 | 95 |

The previous macOS candidate yielded 48 duplicate diagnostics and 94 license
rejections on each architecture.
[Pinned audit results](../../reports/servo-embedding-probe/compatibility-canvas-pinned-audit.json)

Compilation is pending. Native acceptance requires offscreen rendering with
premultiplied pixel readback, translucent image patterns, and filled and
stroked glyphs.

## Exact policy findings

The audit assessment reads the saved cargo-deny diagnostics for every release
target. It checks the policy, lock, Canvas patch, tool and advisory pins, the
final audit summaries, and each reported package and immediate dependency
edge against the candidate lock.

```sh
python3 -B fixtures/servo-svg-alignment/assess-audit.py \
  --audit reports/servo-embedding-probe/compatibility-canvas-pinned-audit.json \
  --lock reports/servo-embedding-probe/compatibility-workspace-icu21-svg-font.Cargo.lock \
  > reports/servo-embedding-probe/compatibility-canvas-policy-findings.json
```

A zero exit confirms that the saved evidence is consistent. The generated
`dependency_audit_passed` field records the candidate verdict. The report
includes rejected license expressions and their individual terms, duplicate
versions, and the package edges that introduced them on each target.

The saved candidate rejects Servo 0.8.0 (MPL-2.0), an immediate
`cate-browser` dependency, on all eight targets. All eight target audits
share 94 rejected package versions, including 81 with a rejected MPL-2.0
term. Windows additionally rejects MPL-2.0 in `dwrote 0.11.5`. There
are 25 duplicate groups with the same versions across all eight targets.
Further dependency alignment can reduce the duplicate findings. Eligibility
for Servo's own license requires a reviewed release decision.
[Exact package and target findings](../../reports/servo-embedding-probe/compatibility-canvas-policy-findings.json)

## Logger Jiff alignment

The retained Servo audit reports duplicate Jiff and Jiff Core versions on
seven targets. Its only active Jiff 1.0.2 owner on those targets is
`env_logger 0.11.12`. The unfiltered Servo lock also records an optional
`serde_with` edge. The Windows audit has no Jiff duplicate.

The [manifest-only patch](env-logger-jiff.patch) selects the existing
Jiff 0.2.46. It preserves the logger's timestamp, regex and color features.
The source review verifies the candidate lock, registry archives, and notices
and confirms that the patch edits exactly the Jiff requirement in the two
published manifests.

```sh
python3 -B fixtures/servo-svg-alignment/review-jiff.py \
  --lock reports/servo-embedding-probe/compatibility-workspace-icu21-svg-font.Cargo.lock \
  --archives "$probe/archives"
```

The focused Cargo replay uses the extracted logger as a path dependency
and pins Jiff 0.2.46 directly to represent Cate's existing consumer. Both
versions are active before the patch. The aligned resolver removes Jiff
1.0.2, Jiff Core 1.0.1, and Jiff Static 1.0.2 from that focused lock.
Locked offline metadata confirms the logger edge and preserved features
on every release target. To replay, seed a private manifest with the focused
baseline lock, run `cargo update --workspace --locked --offline`, apply the
patch to the extracted logger, then run `cargo update --workspace --offline`.
Compare the resulting lock and run `cargo metadata --locked --offline
--format-version 1 --filter-platform <target>` across the release targets.

The [host smoke](env-logger-jiff-smoke.rs) uses the exact published formatter
with each version of Jiff. It checks whole-second, millisecond, microsecond,
and nanosecond timestamps before, at, and after the Unix epoch. Place the
fixture in two private Cargo packages next to `env_logger-0.11.12`. Use the
fixture as the library source and the corresponding exact Jiff version
as a dev dependency with `default-features = false` and `features = ["std"]`.
Run `cargo test --locked --offline` against each package's resolved lock.

[Logger registry archive](https://static.crates.io/crates/env_logger/env_logger-0.11.12.crate)
[Original Jiff archive](https://static.crates.io/crates/jiff/jiff-1.0.2.crate)
[Aligned Jiff archive](https://static.crates.io/crates/jiff/jiff-0.2.46.crate)
[Pinned source evidence](../../reports/servo-embedding-probe/compatibility-jiff-source-review.json)
[Patch and corrupt-input verification](../../reports/servo-embedding-probe/compatibility-jiff-verification.log)
[Resolver evidence](../../reports/servo-embedding-probe/compatibility-jiff-resolver.json)
[Focused baseline lock](../../reports/servo-embedding-probe/compatibility-jiff-before.Cargo.lock)
[Focused aligned lock](../../reports/servo-embedding-probe/compatibility-jiff-after.Cargo.lock)
[Timestamp smoke evidence](../../reports/servo-embedding-probe/compatibility-jiff-native-smoke.log)

Full Servo resolution, license and duplicate-version audits, and an offscreen
frame remain release gates.

## Audio graph HashBrown alignment

The saved audit reports HashBrown 0.15.5 and FoldHash 0.1.5 on every release
target. Servo Audio uses Petgraph 0.8.3, which is the only owner of the old
HashBrown. That HashBrown version is the only owner of the old FoldHash.
The [candidate patch](petgraph-hashbrown.patch) selects the existing
HashBrown 0.17.2 and declares its Rust 1.85 minimum. Petgraph keeps the
default hasher and inline features and Servo Audio keeps StableGraph.

```sh
python3 -B fixtures/servo-svg-alignment/review-hashbrown.py \
  --lock reports/servo-embedding-probe/compatibility-workspace-icu21-svg-font.Cargo.lock \
  --servo-license "$servo_license" --archives "$probe/archives"
```

To replay, use the verified `petgraph-0.8.3` as a path dependency with
`features = ["stable_graph"]` in a private workspace. Represent the existing
candidate consumer with HashBrown 0.17.2, default features disabled and
`default-hasher` enabled. Seed the manifest with the focused baseline lock
and run `cargo update --workspace --locked --offline`. Apply the patch with
zero fuzz and resolve the private graph again. Locked target-filtered
metadata removes HashBrown 0.15.5 and FoldHash 0.1.5 on all eight targets
while preserving Petgraph's feature set.

The host smoke uses the same stable graph, strongly connected component
detection and reversed depth-first traversal used by Servo Audio. It also
checks the shortest-path result backed by Petgraph's HashBrown map. Use
`petgraph-hashbrown-smoke.rs` as the private probe's library source and run
`cargo test --locked --offline` against each focused lock.

[Petgraph archive](https://static.crates.io/crates/petgraph/petgraph-0.8.3.crate)
[Baseline HashBrown archive](https://static.crates.io/crates/hashbrown/hashbrown-0.15.5.crate)
[Aligned HashBrown archive](https://static.crates.io/crates/hashbrown/hashbrown-0.17.2.crate)
[Servo Audio archive](https://static.crates.io/crates/servo-media-audio/servo-media-audio-0.8.0.crate)
[Source evidence](../../reports/servo-embedding-probe/compatibility-hashbrown-source-review.json)
[Patch and corrupt-input verification](../../reports/servo-embedding-probe/compatibility-hashbrown-verification.log)
[Resolver evidence](../../reports/servo-embedding-probe/compatibility-hashbrown-resolver.json)
[Focused baseline lock](../../reports/servo-embedding-probe/compatibility-hashbrown-before.Cargo.lock)
[Focused aligned lock](../../reports/servo-embedding-probe/compatibility-hashbrown-after.Cargo.lock)
[Host graph smoke](../../reports/servo-embedding-probe/compatibility-hashbrown-native-smoke.log)

Full Servo resolution, license and duplicate-version audits, and an offscreen
frame remain release gates.

## SeaQuery identifier casing

SeaQuery Derive 1.0.0 is the sole owner of Heck 0.4.1 in the retained
candidate. The old dependency treats non-ASCII characters as word
boundaries with its Unicode feature disabled. Heck 0.5 uses Unicode
alphanumeric boundaries. The [candidate patch](sea-query-heck.patch)
selects the existing Heck 0.5.0 and preserves ASCII boundaries at the
four derive conversion sites. Explicit SQL identifier overrides pass
through unchanged.
[Heck 0.5 word boundaries](https://docs.rs/heck/0.5.0/heck/#definition-of-a-word-boundary)

```sh
python3 -B fixtures/servo-svg-alignment/review-heck.py \
  --lock reports/servo-embedding-probe/compatibility-workspace-icu21-svg-font.Cargo.lock \
  --archives "$probe/archives"
```

Use the four published archives listed in the source evidence. The
SeaQuery Derive archive declares its licenses and the source review
verifies the corresponding MIT and Apache notices at its exact upstream
revision. Name those local copies `sea-query-derive-LICENSE-MIT` and
`sea-query-derive-LICENSE-APACHE`. Their hashes match the notices in
the published SeaQuery archive.

For the focused replay, use extracted SeaQuery 1.0.2 as a path dependency
with defaults disabled and `derive` and `backend-sqlite` enabled. Add the
extracted SeaQuery Derive 1.0.0 as a local `[patch.crates-io]` entry, and
require Heck 0.5.0 directly to represent an existing consumer. Seed the probe
with the baseline lock, apply the candidate patch with zero fuzz, and run
`cargo update --workspace --offline`. Locked metadata across all eight
release targets confirms preserved features and removes Heck 0.4.1 from the
focused graph.

Use `sea-query-heck-smoke.rs` as the private package's library source and
run `cargo test --locked --offline` with each lock and the corresponding
extracted derive source. The smoke checks the public derive entry points,
explicit Unicode names, and exact generated SQLite SQL.

[Archive, revision, and notice pins](../../reports/servo-embedding-probe/compatibility-heck-source-review.json)
[Corrupt-input and exact patch checks](../../reports/servo-embedding-probe/compatibility-heck-verification.log)
[Resolver evidence](../../reports/servo-embedding-probe/compatibility-heck-resolver.json)
[Focused baseline lock](../../reports/servo-embedding-probe/compatibility-heck-before.Cargo.lock)
[Focused aligned lock](../../reports/servo-embedding-probe/compatibility-heck-after.Cargo.lock)
[Host derive and SQLite SQL smoke](../../reports/servo-embedding-probe/compatibility-heck-native-smoke.log)

Full Servo resolution, license and duplicate-version audits, and an offscreen
frame remain release gates.

## WebDriver Cookie and Thiserror alignment

The retained candidate uses Cookie 0.16.2 through WebDriver 0.54.0.
The published Rust source contains one private Cookie crate declaration.
WebDriver's own serde types define the cookie wire format. The
[candidate patch](webdriver-dependencies.patch) removes the unused declaration
and dependency and selects the existing Thiserror 2.0.21. The patch preserves
the WebDriver server feature and the wire type definitions.

```sh
python3 -B fixtures/servo-svg-alignment/review-webdriver.py \
  --lock reports/servo-embedding-probe/compatibility-workspace-icu21-svg-font.Cargo.lock \
  --archives "$probe/archives" --mpl-license "$servo_license"
```

Use the seven locked registry archives listed in the source evidence and
the pinned MPL text from the SVG review above. The source verifier checks
WebDriver's original MPL notice and the accompanying MIT and Apache texts
from the Cookie and Thiserror archives. [Mozilla MPL text](https://www.mozilla.org/en-US/MPL/2.0/)

The focused replay uses the extracted WebDriver archive as a path dependency
with defaults disabled and forwards the `server` feature through the private
probe's default feature. Direct pins for Cookie 0.18.2 and Thiserror 2.0.21
represent existing candidate consumers. Seed it with the focused baseline
lock, apply the patch with zero fuzz, then run
`cargo update --workspace --offline`. Locked offline metadata retains the
WebDriver server features across all eight release targets and removes three
old package versions in the focused graph.

Use `webdriver-dependencies-smoke.rs` as the private probe's library source
with a direct `serde_json = "=1.0.154"` dependency. The host smoke runs
`cargo test --locked --offline --no-default-features` for each variant and
checks cookie flags, expiry and optional fields, plus error text, status codes
and JSON using WebDriver's public types.

[Archive, revision, and notice pins](../../reports/servo-embedding-probe/compatibility-webdriver-source-review.json)
[Corrupt-input and exact patch checks](../../reports/servo-embedding-probe/compatibility-webdriver-verification.log)
[Resolver evidence](../../reports/servo-embedding-probe/compatibility-webdriver-resolver.json)
[Focused baseline lock](../../reports/servo-embedding-probe/compatibility-webdriver-before.Cargo.lock)
[Focused aligned lock](../../reports/servo-embedding-probe/compatibility-webdriver-after.Cargo.lock)
[Host wire format and error smoke](../../reports/servo-embedding-probe/compatibility-webdriver-native-smoke.log)

Full Servo resolution, license and duplicate-version audits, and an offscreen
frame remain release gates.

## IPC channel UUID alignment

The recorded candidate lock binds the only UUID 0.8.2 edge to
`ipc-channel 0.23.1`. The published IPC manifest caps UUID at
`<1.27.0`. A [manifest-only patch](ipc-uuid.patch) selects the candidate's
existing UUID 1.29.3 with the same `v4` feature. The patched IPC crate
declares Rust 1.89 because UUID 1.29.3 requires it and Cate's pinned
toolchain meets that minimum. The in-process backend uses `Uuid::new_v4()`
and display formatting, and the Windows backend also parses a name in a
test. The patch leaves those call sites unchanged.

Run the source review with the [IPC channel 0.23.1 archive](https://static.crates.io/crates/ipc-channel/ipc-channel-0.23.1.crate)
and the [UUID 1.29.3 archive](https://static.crates.io/crates/uuid/uuid-1.29.3.crate).
It checks the candidate lock and both archive checksums, source revisions,
and MIT and Apache-2.0 notices before generating the patch.

```sh
python3 -B fixtures/servo-svg-alignment/review-ipc-uuid.py \
  --lock reports/servo-embedding-probe/compatibility-workspace-icu21-svg-font.Cargo.lock \
  --ipc "$ipc_archive" --uuid "$uuid_archive" --patch "$probe/ipc-uuid.patch"
cmp "$probe/ipc-uuid.patch" fixtures/servo-svg-alignment/ipc-uuid.patch
patch --batch --fuzz=0 -p1 -d "$probe" < fixtures/servo-svg-alignment/ipc-uuid.patch
```

Apply the patch to a verified crate extracted under the private probe and
add its `[patch.crates-io]` path to the reconstructed candidate workspace
when doing the full audit. The lock projection removes UUID 0.8.2.
`getrandom 0.2.17` still has owners in the unfiltered lock.

The focused Cargo 1.100 resolver probe uses only the extracted IPC crate
and a direct UUID `=1.29.3` dependency to represent the existing candidate
consumer. It starts with the recorded candidate lock, updates the private
probe with `cargo update --workspace`, and fetches its locked graph before
applying the patch. The baseline retains UUID 0.8.2 and 1.29.3. After
applying the patch, `cargo update --workspace --offline` removes UUID
0.8.2 and Getrandom 0.2.17 from this focused graph and adds no packages.
`cargo update --workspace --locked --offline` leaves the new lock unchanged.
Target-filtered metadata verifies UUID 1.29.3 and its `v4` feature on all eight
release targets. Re-run the full candidate audit and exercise named channels
on Windows before adoption. Servo's own MPL-2.0
rejection remains a release decision.

The macOS smoke builds the same aligned lock and exercises a real Mach
one-shot channel between two processes. It transfers an 8192-byte payload
and a reply channel. The second build enables `force-inprocess` and
exchanges independent payloads and reply channels through two distinct
UUID v4 names. The runner bounds each program to 20 seconds and removes
its private build directory.

```sh
bash fixtures/servo-svg-alignment/run-ipc-uuid-smoke.sh "$ipc_archive" "$uuid_archive"
```

[Native and in-process smoke](../../reports/servo-embedding-probe/compatibility-ipc-uuid-native-smoke.log)
[Source review](../../reports/servo-embedding-probe/compatibility-ipc-uuid-source-review.json)
[Reproduction and negative checks](../../reports/servo-embedding-probe/compatibility-ipc-uuid-verification.log)
[Focused offline resolver replay](../../reports/servo-embedding-probe/compatibility-ipc-uuid-resolver.log)
[Focused baseline lock](../../reports/servo-embedding-probe/compatibility-ipc-uuid-before.Cargo.lock)
[Focused aligned lock](../../reports/servo-embedding-probe/compatibility-ipc-uuid-after.Cargo.lock)

## Darwin Mach bindings alignment

The pinned candidate has two owners of Mach2 0.7.0. Servo Base uses the
Darwin monotonic clock on macOS and iOS. Servo Profile reads task memory
on macOS. The [candidate patch](mach2-0.6.patch) gives both consumers the
existing GPUI version 0.6.0 under their original target conditions.

Place the published [Servo Base 0.8.0](https://static.crates.io/crates/servo-base/servo-base-0.8.0.crate),
[Servo Profile 0.8.0](https://static.crates.io/crates/servo-profile/servo-profile-0.8.0.crate),
[Mach2 0.7.0](https://static.crates.io/crates/mach2/mach2-0.7.0.crate), and
[Mach2 0.6.0](https://static.crates.io/crates/mach2/mach2-0.6.0.crate)
archives in a private directory under `target/`. Use the pinned Servo license
from the SVG review above. The command verifies the lock, archives,
revisions, and notices before generating the two manifest edits.

```sh
python3 -B fixtures/servo-svg-alignment/review-mach2.py \
  --lock reports/servo-embedding-probe/compatibility-workspace-icu21-svg-font.Cargo.lock \
  --archives "$probe" --servo-license "$servo_license" \
  --patch "$probe/mach2-0.6.patch" --native
cmp "$probe/mach2-0.6.patch" fixtures/servo-svg-alignment/mach2-0.6.patch
```

With `--native`, the smoke extracts the pinned Servo call sites and builds
them with both Mach2 versions using the workspace toolchain. On Apple Silicon,
each build verified a Mach clock sample between two measurements in another
process and read the current task's resident and virtual memory. Both builds
use temporary directories. The lock projection removes 0.7.0 after both
edges align. Full candidate resolution and audit, iOS verification, and
offscreen rendering remain pending.
[Source pins and native evidence](../../reports/servo-embedding-probe/compatibility-mach2-native-smoke.json)
[Patch replay and archive rejection](../../reports/servo-embedding-probe/compatibility-mach2-verification.log)

## Browser connector source review

Use the [Servo 0.8.0 archive](https://static.crates.io/crates/servo/servo-0.8.0.crate)
and [Servo Net 0.8.0 archive](https://static.crates.io/crates/servo-net/servo-net-0.8.0.crate).
The source review verifies the archive hashes, revision, and paths before
printing the public builder methods and connection call sites.

```sh
python3 -B fixtures/servo-svg-alignment/inspect-connectors.py \
  --servo target/servo-embedding-probe/servo-0.8.0.crate \
  --net target/servo-connector-archives/servo-net-0.8.0.crate
```

The HTTP client installs a connector that uses the HTTP, HTTPS, and no-proxy
preferences. The WebSocket path dials TCP separately and uses the original URL
for its request builder and TLS. The public Servo builder has a protocol
registry, and the resource delegate can supply an alternate response. The
browser's connection hook must cover both socket paths. The policy audit
above still gates native rendering.
[Verified source locations](../../reports/servo-embedding-probe/connector-source-audit.json)

## Composed dependency candidate

[compose.py](compose.py) restores the font-aligned candidate from its pinned
archives and adds the IPC, Mach2, Jiff, Petgraph, SeaQuery Derive and WebDriver
patches in one private copy of the Cargo workspace. It verifies all 15 patch
inputs, checks the retained baseline lock digest and applies every patch with
zero fuzz. Use Python 3.12 or later for TAR extraction filtering.

Run the following from the repository root with the pinned toolchain and
cargo-deny 0.21.0 on PATH. The current repository's advisory checkout must be
clean at the revision recorded in `config/tools.json`.

```sh
repo="$PWD"
probe="$(mktemp -d "$repo/target/servo-compose.XXXXXXXX")"
mkdir "$probe/archives" "$probe/cargo"
python3 -B fixtures/servo-svg-alignment/compose.py pins > "$probe/pins.json"
python3 - "$probe" <<'PY'
import json
import sys
import urllib.request
from pathlib import Path

probe = Path(sys.argv[1])
for name, pin in json.loads((probe / "pins.json").read_text()).items():
    urllib.request.urlretrieve(pin["url"], probe / "archives" / f"{name}.crate")
PY
python3 -B fixtures/servo-svg-alignment/compose.py prepare \
  --out "$probe" --archives "$probe/archives"

export CARGO_HOME="$probe/cargo"
export CARGO_TARGET_DIR="$probe/build"
mkdir -p "$probe/workspace/target"
cp -R "$repo/target/advisory-db" "$probe/workspace/target/"
cd "$probe/workspace"

audit() {
  local log_dir="$probe/audit-$1"
  local release_target result
  mkdir "$log_dir"
  result=0
  cargo deny --frozen --exclude-dev --features cate-desktop/native-ui \
    --format json check --show-stats advisories sources \
    > "$log_dir/advisories-sources.jsonl" 2>&1 || result=$?
  printf 'advisories-sources %s\n' "$result" >> "$log_dir/status"
  for release_target in aarch64-apple-darwin x86_64-apple-darwin \
    aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios \
    aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu x86_64-pc-windows-msvc
  do
    result=0
    cargo deny --frozen --exclude-dev --features cate-desktop/native-ui \
      --target "$release_target" --format json check --show-stats bans licenses \
      > "$log_dir/$release_target.jsonl" 2>&1 || result=$?
    printf '%s %s\n' "$release_target" "$result" >> "$log_dir/status"
  done
}

cargo update --workspace
cargo update --workspace --locked --offline
cargo fetch --locked
cp Cargo.lock "$probe/baseline.Cargo.lock"
audit before
cmp Cargo.lock "$probe/baseline.Cargo.lock"

python3 -B "$repo/fixtures/servo-svg-alignment/compose.py" align \
  --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo fetch --locked
cargo update --workspace --locked --offline
cp Cargo.lock "$probe/composed.Cargo.lock"
audit after
cmp Cargo.lock "$probe/composed.Cargo.lock"
```

Rebasing the retained font lock on the current workspace added 18 dependency
edges in seven existing Cate workspace records. Package identities and registry
checksums matched the retained lock. The baseline audit reproduced every
historical failing crate, rejected license, and diagnostic count.

The composed lock removed eight package versions and switched seven registry
packages to checksum-verified local sources. It selected zero new versions.
The lock went from 1,043 to 1,035 records. All 977 baseline and 962 composed
registry archives matched the respective lock checksums.

| Release targets | Duplicate diagnostics before and after | License rejection diagnostics before and after |
| --- | ---: | ---: |
| macOS | 43 → 32 | 94 → 93 |
| iOS | 30 → 20 | 94 → 93 |
| Linux | 28 → 18 | 94 → 93 |
| Windows | 25 → 17 | 95 → 94 |

Jiff 1.0.2 and Getrandom 0.2.17 remain in the full lock through other edges.
Their duplicate diagnostics cleared wherever they occurred in the audited
targets. Direct Servo 0.8.0 under MPL-2.0 is still rejected on all eight targets.
Foldhash 0.1.5 accounts for the single license rejection removed per target.
Advisories and sources pass, and bans and licenses still exit 6. A native
browser frame remains pending.

[Audit summary and exact edge delta](../../reports/servo-embedding-probe/compatibility-composed-summary.json) ·
[Current baseline lock](../../reports/servo-embedding-probe/compatibility-composed-baseline.Cargo.lock) ·
[Composed candidate lock](../../reports/servo-embedding-probe/compatibility-composed-candidate.Cargo.lock) ·
[Raw frozen audit logs](../../reports/servo-embedding-probe/compatibility-composed-audit.tar.gz)

## Headers, CSP and WebDriver digest alignment

The [manifest patch](headers-csp-digests.patch) moves Headers 0.4.2 to SHA-1
0.11, Content Security Policy 0.9.0 to SHA-2 0.11, and both packages and
WebDriver 0.54.0 to Base64 0.23.1. These owners request Base64's existing
`std` feature explicitly to avoid requesting the new default SIMD feature.
The patch changes only Cargo manifests and leaves the archive notices intact.

Build and resolve the composed baseline using the previous section. Run
`compose.py digest-pins` to list the two additional crate archives and their
checksums. Download these into the same archive directory and apply the patch
from the probe workspace.

```sh
python3 -B "$repo/fixtures/servo-svg-alignment/compose.py" align-digests \
  --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo fetch --locked
cargo update --workspace --locked --offline
cp Cargo.lock "$probe/digest.Cargo.lock"
audit digest
cmp Cargo.lock "$probe/digest.Cargo.lock"
```

The [native fixture](headers-csp-digests-smoke.rs) ran against both locks on
Apple Silicon macOS. It covered the RFC 6455 WebSocket handshake, fixed
SHA-256, SHA-384 and SHA-512 Content Security Policy hashes with positive and
negative outcomes, and WebDriver's URL-safe Base64 decode-error conversion.
To run it, make an isolated Cargo workspace with the fixture as its library,
Headers, Content Security Policy, and WebDriver as path dependencies from the
stage being tested, HTTP 1.4, and Base64 pinned to the stage's version with
`std` enabled and default features disabled. Use WebDriver with default
features disabled for this fixture. Run `cargo test --locked --offline --jobs 2`
against the corresponding focused lock.

The frozen audit verified 962 baseline and 952 aligned registry archives. The
aligned lock removed eight package versions and selected no new versions.
Every target lost seven duplicate diagnostics. The remaining counts are 25 on
macOS, 13 on iOS, 11 on Linux, and 10 on Windows. Advisories and sources pass.
License rejections stayed at 93 on macOS, iOS, and Linux and 94 on Windows,
including direct Servo 0.8.0 under MPL-2.0 on every target. Bans and licenses
continue to exit 6 on all eight targets.

[Exact dependency delta and source pins](../../reports/servo-embedding-probe/compatibility-digest-summary.json) ·
[Baseline lock](../../reports/servo-embedding-probe/compatibility-digest-baseline.Cargo.lock) ·
[Aligned lock](../../reports/servo-embedding-probe/compatibility-digest-candidate.Cargo.lock) ·
[Native smoke](../../reports/servo-embedding-probe/compatibility-digest-native-smoke.log) ·
[Baseline smoke lock](../../reports/servo-embedding-probe/compatibility-digest-smoke-before.Cargo.lock) ·
[Aligned smoke lock](../../reports/servo-embedding-probe/compatibility-digest-smoke-after.Cargo.lock) ·
[Raw frozen audit logs](../../reports/servo-embedding-probe/compatibility-digest-audit.tar.gz)

## WebRender CoreText alignment

The [manifest patch](webrender-coretext.patch) selects the Apple dependencies
already used by GPUI for WebRender's glyph rasterizer. It enables the CoreText
21 `link` feature and keeps that dependency's default features disabled. The
composer verifies the crate checksum and revision and requires the published
and patched manifests to match the digests from the
[native glyph probe](../servo-coretext/README.md). That probe previously
produced identical glyph output on Apple Silicon. This replay exercises the
combined resolver and policy checks.

Build and resolve the digest-aligned candidate using the previous section.
Run `compose.py coretext-pins` to get the extra archive URL and checksum.
Place that archive in the same archive directory and run the following from
the probe workspace.

```sh
python3 -B "$repo/fixtures/servo-svg-alignment/compose.py" align-coretext \
  --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo update --workspace --locked --offline
cp Cargo.lock "$probe/coretext.Cargo.lock"
audit coretext
cmp Cargo.lock "$probe/coretext.Cargo.lock"
```

The baseline matched the retained digest-aligned lock byte for byte. The
combined lock removed CoreText 20.1.0, moved one checksum-verified registry
package to a path source, and selected no new versions. The pinned audit
verified 952 baseline and 950 aligned registry archives. Duplicate diagnostics
fell from 25 to 20 on macOS and from 13 to 11 on iOS. Linux remains at 11 and
Windows at 10. Other owners keep older versions of Bitflags, Core Foundation,
and Core Graphics in the full lock through dependencies outside the audited
Apple graph.

Advisories and sources pass. All eight release targets still reject direct
Servo 0.8.0 under MPL-2.0, and the full license rejection sets are unchanged.
Bans and licenses exit 6 on every target.

[Audit summary and source pins](../../reports/servo-embedding-probe/compatibility-coretext-composed-summary.json) ·
[Baseline lock](../../reports/servo-embedding-probe/compatibility-digest-candidate.Cargo.lock) ·
[Aligned lock](../../reports/servo-embedding-probe/compatibility-coretext-composed-candidate.Cargo.lock) ·
[Raw frozen audit logs](../../reports/servo-embedding-probe/compatibility-coretext-composed-audit.tar.gz) ·
[Pinned upstream WebRender license](../../reports/servo-embedding-probe/compatibility-coretext-webrender.LICENSE)

## Fontconfig XML alignment

The [manifest patch](fontconfig-roxmltree.patch) moves Fontconfig Parser 0.5.8
to the roxmltree 0.21.2 release used by Usvg. It leaves the published
parser source and MIT license intact. Fontdb 0.24.0 consumes merged alias
and directory data. The [native fixture](fontconfig-roxmltree-smoke.rs)
checked the alias lists, DTD entity expansion, relative directory includes,
lexical merge order, directory resets and malformed XML handling with both
XML versions on Apple Silicon.

Use the CoreText stage above as the starting point. Run
`compose.py fontconfig-pins` for the archive URLs and checksums. Place the
Fontconfig Parser archive in the same archive directory. The composer
requires the CoreText lock to match the retained audit before applying the
manifest patch.

```sh
python3 -B "$repo/fixtures/servo-svg-alignment/compose.py" align-fontconfig \
  --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo fetch --locked --offline
cargo update --workspace --locked --offline
cp Cargo.lock "$probe/fontconfig.Cargo.lock"
audit fontconfig
cmp Cargo.lock "$probe/fontconfig.Cargo.lock"
```

To replay the native tests, make two isolated Cargo workspaces with the
fixture as `src/lib.rs`. Set `fontconfig-parser` as a dev-dependency from
outside each smoke workspace directory. Use the extracted published source
for the control and the patched source for the aligned workspace. Copy the
respective smoke locks below and run `cargo test --locked --offline --jobs 1`.
The tests create their Fontconfig inputs under each workspace root.

The aligned lock removes roxmltree 0.20.0 and verifies 948 registry archives.
Both Linux targets and all three iOS targets drop from 11 duplicate diagnostics
to 10. macOS stays at 20 and Windows at 10. Advisories and sources pass. The
license rejections are unchanged and include direct Servo 0.8.0 under MPL-2.0
on all eight targets. Bans and licenses exit 6 on every target.

[Audit summary](../../reports/servo-embedding-probe/compatibility-fontconfig-summary.json) ·
[Aligned lock](../../reports/servo-embedding-probe/compatibility-fontconfig-candidate.Cargo.lock) ·
[Raw frozen audit logs](../../reports/servo-embedding-probe/compatibility-fontconfig-audit.tar.gz) ·
[Native smoke](../../reports/servo-embedding-probe/compatibility-fontconfig-native-smoke.log) ·
[Control smoke lock](../../reports/servo-embedding-probe/compatibility-fontconfig-smoke-before.Cargo.lock) ·
[Aligned smoke lock](../../reports/servo-embedding-probe/compatibility-fontconfig-smoke-after.Cargo.lock) ·
[Pinned upstream license](../../reports/servo-embedding-probe/compatibility-fontconfig-parser.LICENSE)

## Bindgen build dependencies

The [manifest patch](bindgen-dependencies.patch) aligns the Bindgen 0.72.1
build dependency of Mozjs to the Shlex 2.0.1 and Itertools 0.15.0 releases
already in the graph. Bindgen uses `shlex::split` for extra Clang arguments
and `peeking_take_while` to collect consecutive plain fields and bitfields.
Both APIs compile with the aligned releases. The patched archive keeps
Bindgen's source code, runtime feature selection and BSD-3-Clause notice.

Build and resolve the exact retained Fontconfig stage before alignment.
Use `compose.py bindgen-pins` to list archive digests and URLs, and place
the pinned Bindgen archive in the same archive directory. Run the following
from the probe workspace.

```sh
python3 -B "$repo/fixtures/servo-svg-alignment/compose.py" align-bindgen \
  --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo fetch --locked --offline
cargo update --workspace --locked --offline
cp Cargo.lock "$probe/bindgen.Cargo.lock"
audit bindgen
cmp Cargo.lock "$probe/bindgen.Cargo.lock"
```

The native fixture runs once against the published archive and once against
the aligned path. Use two private workspaces with a package named
`cate-bindgen-compatibility` at version `0.0.0`, edition 2021, resolver 2,
and the [generator](bindgen-dependencies-smoke.rs) as `src/main.rs`. For
each stage, use the archived smoke lock and set Bindgen to the corresponding
path with default features disabled and `runtime` enabled, as in Mozjs.
Set `LIBCLANG_PATH` to the Xcode toolchain's `usr/lib` and write the
generator's output next to the [layout test](bindgen-dependencies-layout.rs).

```sh
mkdir -p "$probe/probe include"
printf '#define SERVO_PROBE_OFFSET 11\n' > "$probe/probe include/servo_probe_args.h"
export BINDGEN_EXTRA_CLANG_ARGS="-I '$probe/probe include' -DSERVO_PROBE_INPUT=9"
cargo run --locked --offline --jobs 1 > generated.rs
rustc --edition 2024 --test layout.rs -o layout
./layout
```

Compare both copies of `generated.rs` with `cmp`. Both builds produced the
same bytes on arm64 macOS with Apple Clang 21.0.0. The quoted include path
and macro argument reached Clang, the evaluated constant matched, and the
Rust test exercised mixed plain fields and bitfield groups.

The frozen audit verified 948 baseline and 945 aligned registry archives.
The candidate removes Shlex 1.3.0 and Itertools 0.13.0. Two other Itertools
versions remain. macOS moves from 20 to 19 duplicate diagnostics, and iOS,
Linux, and Windows move from 10 to 9. Advisories and sources pass. The
license findings still include direct Servo 0.8.0 under MPL-2.0 on all eight
release targets, and both bans and licenses still exit 6.

[Aligned lock](../../reports/servo-embedding-probe/compatibility-bindgen-candidate.Cargo.lock) ·
[Audit summary](../../reports/servo-embedding-probe/compatibility-bindgen-summary.json) ·
[Raw frozen audit logs](../../reports/servo-embedding-probe/compatibility-bindgen-audit.tar.gz) ·
[Native fixture results](../../reports/servo-embedding-probe/compatibility-bindgen-native-smoke.log) ·
[Baseline smoke lock](../../reports/servo-embedding-probe/compatibility-bindgen-smoke-before.Cargo.lock) ·
[Aligned smoke lock](../../reports/servo-embedding-probe/compatibility-bindgen-smoke-after.Cargo.lock) ·
[Pinned upstream license](../../reports/servo-embedding-probe/compatibility-bindgen.LICENSE)

## C expression parser alignment

Bindgen's cexpr 0.6.0 is the sole owner of Nom 7.1.3 in the retained
candidate. The [patch](cexpr-nom.patch) moves cexpr to Nom 8.0.0. It
implements Nom's input trait for an internal token-slice wrapper and
preserves borrowed input and remaining slices at the Bindgen call sites.
The patch leaves the original cexpr notices and tests intact.

Reconstruct the exact Bindgen-aligned stage first. List source URLs and
checksums with `compose.py cexpr-pins` and place the cexpr archive in
the same archive directory. Run the following from the probe workspace.

```sh
python3 -B "$repo/fixtures/servo-svg-alignment/compose.py" align-cexpr \
  --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo fetch --locked --offline
cargo update --workspace --locked --offline
cp Cargo.lock "$probe/cexpr.Cargo.lock"
audit cexpr
cmp Cargo.lock "$probe/cexpr.Cargo.lock"
```

For the published Clang suite, use two private copies of cexpr, one with
the patch applied. Append an empty `[workspace]` table to each private copy
and seed them with the matching upstream smoke locks below. Set
`LIBCLANG_PATH` and `DYLD_LIBRARY_PATH` to Xcode's toolchain `usr/lib`,
then run `cargo test --locked --offline --jobs 1` in each copy. Both pass
six upstream Clang tests and the function-like macro doctest.

For Bindgen, use the same generator and layout test from the previous
section. Both variants use the aligned Bindgen manifest with Mozjs's
`runtime` feature. The reference uses the existing Bindgen aligned smoke
lock. Use the new Bindgen smoke lock and a `[patch.crates-io]` path to the
patched cexpr in the second fixture. Both generated Rust files are byte
identical, including the evaluated C macro and the mixed bitfield layout.

The frozen audit verified 945 baseline and 942 aligned registry input
archives. The full lock drops Nom 7.1.3 and Minimal Lexical 0.2.1.
Duplicate diagnostics fall from 19 to 18 on macOS and from 9 to 8 on iOS,
Linux, and Windows. Advisories and sources pass. License findings still
include direct Servo 0.8.0 under MPL-2.0 on all eight targets.

[Aligned lock](../../reports/servo-embedding-probe/compatibility-cexpr-candidate.Cargo.lock) ·
[Audit summary](../../reports/servo-embedding-probe/compatibility-cexpr-summary.json) ·
[Raw frozen audit logs](../../reports/servo-embedding-probe/compatibility-cexpr-audit.tar.gz) ·
[Upstream Clang tests](../../reports/servo-embedding-probe/compatibility-cexpr-upstream-smoke.log) ·
[Bindgen output check](../../reports/servo-embedding-probe/compatibility-cexpr-bindgen-smoke.log) ·
[Upstream reference lock](../../reports/servo-embedding-probe/compatibility-cexpr-upstream-before.Cargo.lock) ·
[Upstream aligned lock](../../reports/servo-embedding-probe/compatibility-cexpr-upstream-after.Cargo.lock) ·
[Aligned Bindgen smoke lock](../../reports/servo-embedding-probe/compatibility-cexpr-bindgen-smoke.Cargo.lock) ·
[Pinned MIT notice](../../reports/servo-embedding-probe/compatibility-cexpr.LICENSE-MIT) ·
[Pinned Apache notice](../../reports/servo-embedding-probe/compatibility-cexpr.LICENSE-APACHE)

## Darling and Syn alignment

The retained cexpr-aligned graph has three Darling 0.20.11 owners.
The [patch](darling-syn3.patch) aligns SeaQuery Derive, Stylo Derive and
To Shmem Derive to the existing Darling 0.24.1 and Syn 3.0.10. Stylo and
To Shmem also use the existing Synstructure 0.14.0. Stylo reconstructs
Syn's type variants explicitly and carries path attributes through its
type mapping. The prior SeaQuery Heck pin stays in place.

Reconstruct the cexpr-aligned workspace and check its retained lock hash.
List the additional source pins with `compose.py darling-pins`, place the
archives in the same private directory, and run the following from the
private workspace.

```sh
python3 -B "$repo/fixtures/servo-svg-alignment/compose.py" align-darling \
  --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo fetch --locked --offline
cargo update --workspace --locked --offline
cp Cargo.lock "$probe/darling.Cargo.lock"
audit darling
cmp Cargo.lock "$probe/darling.Cargo.lock"
```

For the host tests, place [the SQL fixture](sea-query-heck-smoke.rs) and
[the derive fixture](darling-derive-smoke.rs) under `tests/` in each private
probe. Use the corresponding smoke locks below. Use SeaQuery 1.0.2 with
defaults off and `derive` and `backend-sqlite` on, Heck 0.5.0, Stylo Traits
and Stylo Derive 0.23.0, To Shmem 0.7.0 with `servo`, and To Shmem Derive
0.3.0. The reference patches only SeaQuery Derive to its Heck-aligned
source. The candidate patches all three derives to the Darling-aligned
sources. Run `cargo test --locked --offline --jobs 1` in each.

Both variants passed four tests. They cover explicit Unicode identifiers,
exact SQLite SQL, CSS keyword, function, comma and skip attributes, and
the bytes copied by the native shared-memory builder. The frozen audit
verified 942 baseline and 937 aligned registry archives. The lock drops
all three Darling 0.20.11 packages. Duplicate diagnostics fall from 18 to
15 on macOS and from 8 to 5 on iOS, Linux and Windows. Advisories and
sources pass. The license findings, including direct Servo 0.8.0 under
MPL-2.0, are unchanged on all eight targets.

[Aligned lock](../../reports/servo-embedding-probe/compatibility-darling-candidate.Cargo.lock) ·
[Audit summary, source and notice pins](../../reports/servo-embedding-probe/compatibility-darling-summary.json) ·
[Raw frozen audit logs](../../reports/servo-embedding-probe/compatibility-darling-audit.tar.gz) ·
[Reference native tests](../../reports/servo-embedding-probe/compatibility-darling-before-smoke.log) ·
[Aligned native tests](../../reports/servo-embedding-probe/compatibility-darling-after-smoke.log) ·
[Reference smoke lock](../../reports/servo-embedding-probe/compatibility-darling-smoke-before.Cargo.lock) ·
[Aligned smoke lock](../../reports/servo-embedding-probe/compatibility-darling-smoke-after.Cargo.lock) ·
[SeaQuery Apache notice](../../reports/servo-embedding-probe/compatibility-darling-sea-query.LICENSE-APACHE) ·
[SeaQuery MIT notice](../../reports/servo-embedding-probe/compatibility-darling-sea-query.LICENSE-MIT) ·
[MPL notice](../../reports/servo-embedding-probe/compatibility-darling-stylo.LICENSE-MPL)

## Stylo Rand alignment

The [patch](stylo-rand.patch) updates Stylo's CSS `random()` sampling call
to Rand 0.10.4. The CSS cache-key hash is unchanged. Both versions generate
values in `[0, 1)` and return the same value each time within a version
for a given seed. Some exact sample values change with the dependency
update. The CSSWG draft leaves this mapping to the implementation.
[CSS random cache keys](https://drafts.csswg.org/css-values-5/#random-caching)

Reconstruct the Darling-aligned candidate and run `compose.py
stylo-rand-pins` for the additional archives. Place the archives in
the usual private archive directory and run the following from the private
workspace.

```sh
python3 -B "$repo/fixtures/servo-svg-alignment/compose.py" align-stylo-rand \
  --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo update --workspace --locked --offline
cp Cargo.lock "$probe/stylo-rand.Cargo.lock"
audit stylo-rand
cmp Cargo.lock "$probe/stylo-rand.Cargo.lock"
```

To run the [leaf tests](stylo-rand-smoke.rs), use a standalone private Cargo
workspace and place the fixture at `tests/behavior.rs`. Set the development
dependencies as follows and use the retained smoke lock.

```toml
[dev-dependencies]
rand_before = { package = "rand", version = "=0.8.8", default-features = false, features = ["small_rng"] }
rand_after = { package = "rand", version = "=0.10.4", default-features = false }
```

Run `cargo test --locked --offline --jobs 1`. These tests exercise the
sampling call on the host. The release-target audit exercises the resolved
dependency graph.

Both host tests passed and the offline replay reproduced the candidate lock
byte for byte. The eight target audits removed the Rand and Rand Core
duplicate diagnostics. The macOS targets went from 15 to 13 duplicates, and
the other targets went from 5 to 3. The 1,018 lock records still include Rand
0.8.8 through the inactive `zed-scap` dependency. The advisory and source
checks passed. License rejections remained at 93 per target and 94 on Windows,
leaving the policy gate blocked and full Servo rendering unverified.

[Audit summary](../../reports/servo-embedding-probe/compatibility-stylo-rand-summary.json) ·
[Raw target audit logs](../../reports/servo-embedding-probe/compatibility-stylo-rand-audit.tar.gz) ·
[Candidate lock](../../reports/servo-embedding-probe/compatibility-stylo-rand-candidate.Cargo.lock) ·
[Replay log](../../reports/servo-embedding-probe/compatibility-stylo-rand-replay.log) ·
[Host test log](../../reports/servo-embedding-probe/compatibility-stylo-rand-smoke.log) ·
[Host test lock](../../reports/servo-embedding-probe/compatibility-stylo-rand-smoke.Cargo.lock) ·
[Verification log](../../reports/servo-embedding-probe/compatibility-stylo-rand-verification.log) ·
[Rand notices](../../reports/servo-embedding-probe/compatibility-stylo-rand-rand.COPYRIGHT) ·
[Rand Apache license](../../reports/servo-embedding-probe/compatibility-stylo-rand-rand.LICENSE-APACHE) ·
[Rand MIT license](../../reports/servo-embedding-probe/compatibility-stylo-rand-rand.LICENSE-MIT) ·
[MPL notice](../../reports/servo-embedding-probe/compatibility-darling-stylo.LICENSE-MPL)

## Itertools alignment

The [manifest patch](itertools-0.14.patch) pins the five remaining owners of
Itertools 0.15.0 to 0.14.0. Bindgen, Servo Net, and Servo Script already use
the private source tree. Servo Fonts and Servo Layout get path overrides
from their exact Servo 0.8.0 archives. The patch preserves the existing
features of all five edges.

Reconstruct the Stylo Rand-aligned candidate, then run `compose.py
itertools-pins` for the additional archive URLs and digests. Put the
archives in the private archive directory. From the private workspace run
the following commands.

```sh
python3 -B "$repo/fixtures/servo-svg-alignment/compose.py" align-itertools \
  --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo update --workspace --locked --offline
cp Cargo.lock "$probe/itertools.Cargo.lock"
audit itertools
cmp Cargo.lock "$probe/itertools.Cargo.lock"
```

The published 0.15.0 changelog identifies a lifetime change in `izip!` for
temporaries. Servo Layout zips owned values with an iterator borrowing the
local cross sizes. Servo Script zips a local iterator with an iterator
from its enclosing scope. The [host fixture](itertools-smoke.rs) covers
both call shapes, as well as forward and reverse UTF-8 glyph offsets,
mutable stable sorting of cookies, Script's mixed-length iterable branches,
UTF-16 name ordering, and validation and formatting results.

Place the host fixture at `tests/behavior.rs` in a standalone Cargo
workspace. Set the package name to `cate-itertools-compatibility`, version
to `0.0.0`, edition to `2024`, and the `itertools` development dependency
to `=0.15.0` or `=0.14.0` with defaults enabled. Select the matching
retained lock and run `cargo test --locked --offline --jobs 1`.

Repeat the Bindgen generation and C layout fixture from the earlier
section for each version. Enable `runtime` with defaults disabled and use
the cexpr path patch from the reconstructed candidate. For 0.15.0 use
the Bindgen archive with `bindgen-dependencies.patch`. For 0.14.0 use the
same source after `itertools-0.14.patch`. Select the matching retained
Bindgen lock, then compare both generated files with `cmp`.

Both versions passed the five host tests and the Bindgen layout check.
Bindgen generated byte-identical bindings. The locked offline replay
reproduced the candidate byte for byte with 1,017 package records.
The frozen audit removed the Itertools duplicate on every release target.
macOS went from 13 to 12 duplicate diagnostics and the other targets went
from 3 to 2. Advisory and source results matched the baseline. License
rejections remained at 93 per target and 94 on Windows. Direct Servo
MPL-2.0 still fails the policy gate, and native rendering remains pending.

[Candidate lock](../../reports/servo-embedding-probe/compatibility-itertools-candidate.Cargo.lock) ·
[Replay log](../../reports/servo-embedding-probe/compatibility-itertools-replay.log) ·
[Audit summary](../../reports/servo-embedding-probe/compatibility-itertools-summary.json) ·
[Raw audit logs](../../reports/servo-embedding-probe/compatibility-itertools-audit.tar.gz) ·
[Host and Bindgen results](../../reports/servo-embedding-probe/compatibility-itertools-smoke.log) ·
[Host 0.15 lock](../../reports/servo-embedding-probe/compatibility-itertools-smoke-0.15.0.Cargo.lock) ·
[Host 0.14 lock](../../reports/servo-embedding-probe/compatibility-itertools-smoke-0.14.0.Cargo.lock) ·
[Bindgen 0.15 lock](../../reports/servo-embedding-probe/compatibility-itertools-bindgen-0.15.0.Cargo.lock) ·
[Bindgen 0.14 lock](../../reports/servo-embedding-probe/compatibility-itertools-bindgen-0.14.0.Cargo.lock) ·
[Itertools MIT](../../reports/servo-embedding-probe/compatibility-itertools.LICENSE-MIT) ·
[Itertools Apache](../../reports/servo-embedding-probe/compatibility-itertools.LICENSE-APACHE) ·
[Servo MPL notice](../../reports/servo-embedding-probe/compatibility-darling-stylo.LICENSE-MPL)

## GPUI HTML parser alignment

The [candidate patch](gpui-html-parser.patch) pins GPUI Base to the HTML
parser already used by Servo, `html5ever 0.40.1`, and pins the corresponding
`markup5ever_rcdom 0.40.1+unofficial` release. The minifier uses the DOM's
`StrTendril` type and lowercases qualified-name atoms through their string
interface. The HTML parser and Markdown entity lookup
continue to use the same interfaces. The old HTML and PHF generator overrides
are removed from the candidate manifest.

Reconstruct the Itertools-aligned candidate and fetch its locked archives
into the private Cargo cache without a target filter. The current workspace
uses the pinned `gpui-pre-macos 0.3.12` file-drop patch, so its baseline
resolution removes that package's registry source and checksum. The HTML
alignment accepts either exact baseline. Use `compose.py
gpui-html-pins` to obtain the four archive URLs and SHA-256 values. Place
those archives in the private archive directory. Place the verified RC DOM
archive in the cache for the crates.io sparse index and ensure the same
index has the `0.40.1+unofficial` record. The update and each target audit
reuse this one download set.

The [headless fixture](gpui-html-smoke.rs) exercises the public GPUI Base
text state. It checks malformed HTML paragraph recovery and collapsed
whitespace around inline elements, exact nested preformatted code, and the
source byte ranges of single and multi-scalar Markdown entities. Each smoke
workspace retains its copy of the selected GPUI Base source and uses the
private candidate's pinned dependencies.

```sh
compose="$repo/fixtures/servo-svg-alignment/compose.py"
python3 -B "$compose" prepare-gpui-html-control --out "$probe"
control="$probe/gpui-html-control/Cargo.toml"
cargo update --workspace --offline --manifest-path "$control"
cargo run --locked --offline --manifest-path "$control"

python3 -B "$compose" align-gpui-html --out "$probe" --archives "$probe/archives"
cargo update --workspace --offline
cargo update --workspace --locked --offline
cargo fetch --locked --offline
cp Cargo.lock "$probe/gpui-html.Cargo.lock"
audit gpui-html
cmp Cargo.lock "$probe/gpui-html.Cargo.lock"

python3 -B "$compose" prepare-gpui-html-smoke --out "$probe"
smoke="$probe/gpui-html-smoke/Cargo.toml"
cargo update --workspace --offline --manifest-path "$smoke"
cargo run --locked --offline --manifest-path "$smoke"
```

Compare the release-target audit against the Itertools baseline. Require the
HTML family to resolve once and retain the existing Syn and license findings.
Verify the new RC DOM package identity and checksum in the candidate lock.

Both the baseline and aligned GPUI fixtures passed on Apple Silicon. The
frozen candidate matched all 921 registry archive checksums and removed ten
duplicate groups on each macOS target. All eight targets retain two duplicate
groups, Syn and Synstructure. The license rejection sets are unchanged.
[Candidate comparison](../../reports/servo-embedding-probe/compatibility-gpui-html-summary.json) ·
[Baseline GPUI run](../../reports/servo-embedding-probe/compatibility-gpui-html-control-final.log) ·
[Aligned GPUI run](../../reports/servo-embedding-probe/compatibility-gpui-html-smoke-final.log)

## Rebuilding the browser host

`rebuild-host.py` builds `cate-browser-host` from the committed `cate-browser`
sources on top of the reviewed Servo composition. It needs the retained
evidence under `reports/` and the stage `target/servo-dev-stage-v4`.

```sh
script=fixtures/servo-svg-alignment/rebuild-host.py
python3 -B -I "$script" --work target/servo-rebuild --dry-run
python3 -B -I "$script" --work target/servo-rebuild --build --test-probes \
  --archive-cache target/servo-dev-stage-v4/registry \
  --tool-wheels "$wheels" --cargo-home "$private_cargo_home"
```

- Without `--build` it fetches, composes and verifies, and stops before Cargo.
- It refuses to start below 16 GiB of free disk. A cold build takes about 11
  minutes with one job; `CARGO_BUILD_JOBS` changes that.
- Put the CMake and Ninja wheels into a directory yourself: their digests are
  pinned, but no URL is. They are `cmake-4.2.3-py3-none-macosx_10_10_universal2.whl`
  and `ninja-1.13.0-py3-none-macosx_10_9_universal2.whl` on PyPI.
- Keep the Cargo home outside the checkout. Inside it, Cargo takes the
  SpiderMonkey helper manifests for workspace members.
- Staging needs `--test-probes`, because `stage-reviewed-release.py` drives
  them.
- It refuses the build if a manifest of the first-party crates changed since
  the composed revision, because the reviewed lock would no longer hold.

Stage the result with the commands the script prints, and add
`--expanded-favicon-base target/servo-dev-stage-v4-png`. `--title-stage` and
`--registry-archives` take `target/servo-dev-stage-v4` and its `registry`. The
Servo notice is the file in that stage's `notices` that
`selected_source_verified.notice_sha256` in `source-evidence.json` names. The
stage goes to `target/servo-dev-stage-v<BOOTSTRAP_VERSION>`. Check it with:

```sh
CATE_SERVO_STAGE_UNDER_TEST=<stage> cargo test -p xtask --bin xtask \
  native_development_admits_a_staged_current_source_host -- --ignored
```
