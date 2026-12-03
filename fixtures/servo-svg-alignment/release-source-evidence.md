# Servo release source evidence

The retained Itertools-aligned candidate audit rejects the direct Servo 0.8.0
dependency on all eight release targets. Its published crate omits the
top-level MPL notice. Supply the exact locked archive and the notice from the
revision recorded inside that archive. [Published Servo crate](https://static.crates.io/crates/servo/servo-0.8.0.crate) · [Pinned Servo notice](https://raw.githubusercontent.com/servo/servo/4e136d8ef31b7c4748fbfac606ca463f3efd7537/LICENSE)

```sh
python3 -B fixtures/servo-svg-alignment/verify-release-sources.test.py -v
python3 -B fixtures/servo-svg-alignment/verify-release-sources.py \
  --archive target/servo-embedding-probe/servo-0.8.0.crate \
  --notice target/servo-embedding-probe/LICENSE.servo \
  --direct-only \
  > reports/servo-embedding-probe/compatibility-itertools-release-sources.json
```

The verifier checks the saved audit, lock and policy hashes, tool and target
pins, direct dependency finding, exact crate bytes, packaged revision and
notice SHA-256. Use `--reports` to supply an alternate directory containing
the same retained audit inputs. Add `--registry-archives <directory>` to
check additional rejected registry packages. Place the locked
`<name>-<version>.crate` archives directly in that directory. Each verified
archive record includes the archive SHA-256, packaged manifest SHA-256 and
identity, and the names and digests of any nonempty top-level notice files
or a regular file designated by the manifest's `license-file` field. An
archive without a packaged notice has verified archive bytes and retains a
pending notice entry.

Use `--upstream-notices <directory>` to supply the two additional notice
files below. Save each file under its SHA-256 with no extension. The verifier
requires the locked archive to declare the expected repository and license
and to carry the precise Git revision and component path.

| Upstream notice | SHA-256 |
| --- | --- |
| [WebRender](https://raw.githubusercontent.com/servo/webrender/2e341fa14234aa6f1dfb8d3309e7eae0f5d1d7f7/LICENSE) | `b946744aeda89b467929585fe8eeb5461847695220c1b168fb375d8abd4ea3d0` |
| [alloc-stdlib](https://raw.githubusercontent.com/dropbox/rust-alloc-no-stdlib/0a81fd6928ea3b33c8cd484aa4575d50ffb98012/LICENSE) | `c0c56f26d9c051cac4d200c34c84e7ae9aaa853e01a982a1df08b09931e518ae` |

The report lists each remaining rejected package version and its affected
targets. Registry entries can need the locked archive and notice, or just
an upstream notice when the archive bytes pass. Path entries require the
candidate's exact applied source and notices.

For an archive from the same Servo revision whose manifest declares only
MPL-2.0, the verifier records the pinned upstream notice when the archive
identifies a component in that repository. Packages with mixed licenses,
a missing declared license file, or a different revision retain their own
notice requirements. A full cache replay verified the direct package
and 77 additional registry archives. The follow-up replay covered all
twenty of its outstanding registry notices and verified five additional
records, including the two packaged dotted-name notices in Brotli and the
packaged notice in SpeexDSP. Fifteen registry notices and sixteen
path-source evidence sets remain open.

Omitting `--direct-only` emits the same verified inventory and exits nonzero
while the rest of the source and notice evidence is pending. The retained
dependency policy verdict stays failed. An archive and notice record attests
the inspected package bytes. Release bundle distribution and compliance
remain separate checks.

## Replaying the audited patched sources

The Synstructure candidate retained one SHA-256 per audited source tree.
Reconstruct it with `compose.py replay-synstructure`, and use the same
pinned archives for the path packages. This mode compares the live source
tree with the retained digest and checks license metadata and notice bytes
against the original archive.

```sh
python3 -B fixtures/servo-svg-alignment/verify-release-sources.py \
  --candidate synstructure --archive "$registry/servo-0.8.0.crate" \
  --notice target/servo-embedding-probe/LICENSE.servo \
  --registry-archives "$registry" --upstream-notices "$notices" \
  --patched-sources "$probe/servo-src" --source-archives "$archives"
```

The replay matched all 19 rejected patched-source records. Fifteen now
have verified notices, including WebRender and its rasterizer at the pinned
revision shared by their archived sources. Four patched-source notices and
fifteen registry notices remain open. [Synstructure source evidence](../../reports/servo-embedding-probe/compatibility-synstructure-release-sources.json)

For the final candidate, follow the [complete Syn replay](syn-owners.md)
and use `--candidate syn-final` with the same verifier arguments. Supply
the retained notice directory containing Mozilla's pinned full MPL text.
The verifier compares the published archive's source file, the header
within it, and the exact upstream revision with the retained provenance.
For a patched source it also compares those bytes after reconstruction.
Servo Script Bindings requires both its embedded MPL notice and its
vendored PLY BSD terms. The replay also verifies Stylo's vendored
MarkupSafe notice.

The final replay checked the direct Servo archive and notice, 71 other
registry archives, and all 22 rejected patched packages. Seventeen
packages gained embedded notice evidence. SpiderMonkey's vendoring history
identifies the Mozilla changeset associated with the crate's source.
The archived pointer matches the Mozilla `LICENSE` file from that
changeset byte for byte. The verifier pins the notice inventory named by
that pointer.

WebDriver's thirteen author files match both Mozilla release snapshots
byte for byte. The crate's recorded Git hash remains unavailable from
the checked mirrors. Place the verified release provenance and matching
license pointer and inventory in the notice directory under their
digests. The full check exits successfully with zero missing records.
The frozen dependency audit still rejects the same license expressions.
[Final source evidence](../../reports/servo-embedding-probe/compatibility-syn-final-release-source-complete.json)
[WebDriver provenance](../../reports/servo-embedding-probe/compatibility-syn-final-webdriver-notice-provenance.json)
[Mozilla publication record](https://bugzilla.mozilla.org/show_bug.cgi?id=1938333#c14)
[Exact revision provenance](../../reports/servo-embedding-probe/compatibility-syn-final-notice-provenance.json)
[SpiderMonkey vendoring history](../../reports/rewrite-independent-spidermonkey-update-lineage.log)

## Approved Servo release candidate

The approved exceptions in the workspace policy cover the exact 94 package
versions and SPDX identifiers rejected by the frozen Syn-aligned candidate.
Each exception corresponds to the archive or reconstructed package tree and
notice in the completed evidence above. The global license allowlist,
advisory snapshot, source restrictions, and duplicate and wildcard bans
retain their existing settings. Cargo-deny matches SemVer requirements
without build metadata. The exact `zstd-sys 2.1.3+zstd.1.5.7` archive is
additionally enforced by the candidate lock and its registry checksum.

The rejection replay uses the preserved pre-approval policy. The current
audit instead uses the approved policy and checks advisories, bans,
licenses, and sources with the pinned tools on every release target.
The frame-probe lock adds two direct edges from the isolated browser host
to the already locked DPI and Rustls packages. It selects the same package
identities and checksums.
[Pre-approval policy](pre-servo-deny.toml)
[Approved eight-target audit](../../reports/servo-approved-audit/audit.json)

Run the [final Syn reconstruction](syn-owners.md#completing-the-syn-alignment)
and `compose.py attach-frame-probe --out "$probe"`. Stage the repository's
`assets/`, `config/`, and pinned advisory checkout in the isolated
workspace. The frame build also applies the native-source compatibility
patch for the candidate's enabled Derive More features.

```sh
patch -F 0 -p1 -d "$probe/workspace" < fixtures/servo-svg-alignment/derive-more-syn3.patch
python3 -B fixtures/servo-svg-alignment/audit-approved-candidate.py \
  "$PWD" "$probe/workspace" "$audit_directory"
```

Build `cate-browser-host` in the audited workspace with the
`servo-frame-probe` feature and the locked dependency graph. The historical
workspace keeps the original Desktop dependency edges. The application-side
broker client builds in the product workspace. For an offline SpiderMonkey
source build, first run `cargo metadata --locked --format-version 1` for the
published manifests of `mozjs_normalizer_glue`, `mozjs_locale_glue`,
`mozjs_properties_glue`, `mozjs_unicode_bidi_ffi`, and
`mozjs_collator_glue`, all at 153.6.0. Their header generators use Cargo
metadata with the published crate lockfiles. Check that the same metadata
command succeeds with `--offline` before starting the host build. The workspace lock selects
the Rust dependencies compiled and linked into the host. On macOS, set
`PYTHON3` to the real Python interpreter path so SpiderMonkey's nested
virtual environments can locate the standard library. Set
`MOZBUILD_STATE_PATH` to a private build directory.

Capture the host build's Cargo artifact messages and locked metadata from
the candidate workspace. The Apple Silicon verification used a dev profile
with debug information disabled, built SpiderMonkey from source, and limited
Cargo to one build job.

```sh
(
  cd "$probe/workspace"
  CATE_BUILD_ID=servo-frame-probe MOZJS_FROM_SOURCE=1 CARGO_PROFILE_DEV_DEBUG=0 \
    cargo build --locked --offline -j 1 -p cate-browser --bin cate-browser-host \
    --features servo-frame-probe --message-format=json-render-diagnostics > "$browser_artifacts"
  cargo metadata --locked --offline --format-version 1 --filter-platform aarch64-apple-darwin \
    --features cate-browser/servo-frame-probe > "$browser_metadata"
)
```

From the main workspace, collect the dependency notices for the observed host build.

```sh
cargo xtask browser-host-notices --candidate "$probe/workspace" \
  --artifacts "$browser_artifacts" --metadata "$browser_metadata" \
  --binary "$host" > "$browser_notices"
```

The macOS stage carries the browser-host executable, audited lock, frame
proof, exact original crate archives, verified patched trees, and notice
files. The stage helper executes the host against a private loopback page
and verifies both frame samples before emitting the receipt. An approved
audit and source replay provide the stage inputs. The build owner retains
the exact stage receipt digest for desktop assembly.

```sh
python3 -B fixtures/servo-svg-alignment/stage-reviewed-release.py \
  --out "$stage" --candidate "$probe" --host "$host" --audit "$audit" \
  --registry-archives "$registry" --source-archives "$archives" \
  --servo-notice "$servo_notice" --browser-host-notices "$browser_notices" \
  --frame-log "$frame_log"
```

Build the desktop executable with the same `servo-frame-probe` build ID
and retain its dependency notices. Pass the stage directory and receipt
digest to `cargo xtask assemble-desktop`. Assembly verifies the reviewed
artifacts and writes the browser host and corresponding source in the
same app. Sign the nested browser host with the distribution identity
before signing the outer app.

### Numbered-frame candidate

Start from the same final Syn reconstruction and apply the Derive More
patch. Run `compose.py attach-native-surface --out "$probe"` in place of
`attach-frame-probe`. This selects the reviewed Servo Paint package with the
macOS IOSurface patch. The candidate keeps the same reviewed package versions
and enables a direct edge to the already locked Mach bindings. Audit the
resulting workspace with the same pinned command, then build and collect Cargo
metadata with the `servo-native-surface` feature and build ID. Use the same ID
for `build-desktop` and `assemble-desktop`.

Pass `--numbered-frames` to the stage helper. The helper verifies the patched
Paint tree against the original crate archive and the pinned patch. The
stage includes both the original archive and the verified patched tree. The
signed macOS fixture checks frames 1 and 2, including the colors of both
pages, backpressure while frame 1 is outstanding, stale release rejection,
retained pixels in frame 1, and host exit on control EOF. The stage receipt
binds this proof to the executable used for assembly.

### Routed-frame candidate

Use `compose.py attach-routed-surface --out "$probe" --archives "$archives"`
after the same final Syn reconstruction and Derive More patch. This applies
the pinned workspace dialer patch to Servo and Servo Net. The routed candidate
uses the already reviewed package versions, including the published Servo
archive and the patched corresponding source. Audit it with
`audit-approved-candidate.py` and `--routed-surface`. Build and collect metadata
with the `servo-page-routing` feature and use that build ID for Desktop and
browser host artifacts.

The release stage's `--routed-frames` option uses the native fixture that
accepts both page and stylesheet connections through the private dialer. It
checks the original HTTP authority, the same numbered frame lifecycle, and
Metal's exact pixel samples. Desktop's loopback listener forwards through an
admitted workspace tunnel. Public network routing and Desktop panel acceptance
have separate gates.

### Main document outcome and title candidate

Servo can complete a generated network error document at the original URL.
The [main resource outcome patch](main-resource-outcome.patch) carries the
HTTP response URL and outcome from Script to Constellation with the existing
load-finished message. It distinguishes a complete HTTP response from a
generated error document or a failed response body. Constellation publishes
the result for the current top-level pipeline when no replacement is pending.
Changing pipelines clears the result. The renderer can query it for the
exact displayed URL. Servo Net reports interrupted response bodies as load
failures and discards them from its HTTP cache.

The same patch publishes the active top-level pipeline's title through
Constellation. A pipeline change replaces the title observation. The host
pairs the observation with the exact successful main document and emits a
numbered frame for a title-only change. The older load-only stage remains
usable with its original source and frame receipts.

After preparing the pinned routed candidate above, apply and run the
offscreen test in its private workspace.

```sh
python3 -B fixtures/servo-svg-alignment/compose.py attach-main-resource-outcome \
  --out "$probe" --archives "$archives"
python3 -B fixtures/servo-svg-alignment/audit-approved-candidate.py \
  "$PWD" "$probe/workspace" "$audit_directory" --main-resource-outcome
mkdir -m 700 "$probe/main-resource-profile"
(
  cd "$probe/workspace"
  CARGO_BUILD_JOBS=1 cargo run --locked -p cate-browser \
    --features servo-main-resource-outcome --bin cate-browser-host -- \
    --servo-frame-probe --profile "$probe/main-resource-profile"
)
```

The [probe patch](main-resource-outcome-probe.patch) extends the loopback
fixture in the candidate only. The probe requires the known loopback pixels,
successful main document outcome, and title, then tests a connection closed
before headers and a truncated HTTP body. Both failed responses must finish
with a failed outcome and no title. A retired URL must have no outcome or
title exposed by the active WebView.

The resulting lock SHA-256 is
`75389d48d879a6940ebdc9bfe4482fc90b447c5d8bc5cdc21e1413ac46e25202`.
All package versions and dependency edges are inherited from the routed
candidate. The two new path sources are Servo Constellation and Servo
Constellation Traits 0.8.0, extracted from verified registry archives.
The source replay and standalone loopback fixture tests passed. The pinned
audit passed advisories, bans, licenses, and sources on all eight release
targets.
[Source replay](../../reports/rewrite-servo-main-resource-source.log) ·
[Loopback tests](../../reports/rewrite-servo-main-resource-loopback-native.log) ·
[Pinned audit](../../reports/rewrite-history-candidate-audit/audit.json)

The [corresponding source replay](derive-main-resource-source-evidence.py)
checks the exact History patch in both directions. Reversing it restores
the three reviewed routed trees and the two unmodified Constellation archives.
Reapplying it reproduces all five candidate trees. The verifier checks their
manifest license identity and the pinned MPL notice from the Servo revision.
The replay passed and rejected added lines outside the reviewed Constellation
and Servo Net changes.
[Corresponding source evidence](../../reports/rewrite-history-candidate-source-evidence.json) ·
[Constellation tamper check](../../reports/rewrite-history-candidate-source-tamper.log) ·
[Servo Net tamper check](../../reports/rewrite-history-candidate-source-net-tamper.log)

Build and generate browser host notices with `servo-main-resource-outcome`
as both the feature and build ID. Use a fresh private stage directory. The
stage verifies the exact audit and corresponding source. It also requires
two titled, load-confirmed routed frames through the private XPC connection
and runs the offscreen outcome and title probe. The stage receipt
distinguishes title support by exact source evidence and frame proof.
[Routed regression](../../reports/rewrite-history-candidate-routed-regression.log) ·
[History capability rejection](../../reports/rewrite-history-candidate-routed-old-host-rejection.log)

```sh
python3 -B fixtures/servo-svg-alignment/stage-reviewed-release.py \
  --page-titles --out "$stage" --candidate "$probe" \
  --host "$host" --audit "$audit_directory/audit.json" \
  --registry-archives "$registry" --source-archives "$archives" \
  --servo-notice "$servo_notice" --browser-host-notices "$browser_notices" \
  --frame-log "$frame_log"
```

The preceding load-only host built and passed the real offscreen cases after the HTTP
loader began transmitting body read failures and marking failed entries
unavailable to the cache. Its known 64 × 64 frame matched both sample colors.
The private stage also passed both load-confirmed frames through the XPC
broker and verified the original page and stylesheet authorities.
[Offscreen frame and outcome evidence](../../reports/rewrite-history-integrated-frame.log) ·
[XPC and Metal stage evidence](../../reports/rewrite-history-integrated-stage-frame.log) ·
[Stage receipt](../../reports/rewrite-history-integrated-stage-receipt.json)

### Native development with attachment-restricted PDF

After applying the native pull and attachment-restricted PDF overlays, stage
the rebuilt host with `--native-pull --title-stage "$title_stage"
--dev-attachment-pdf` in place of `--page-titles`. The stage verifies the
overlaid host sources and PDF descriptor, and binds the exact asset manifest
to the host receipt alongside the audit, source, notice, and frame evidence.
Native development matches the private Browser control version witnessed by
the signed fixture. Receipts that predate that witness use the workspace
compatibility recorded at build time.
Release assembly requires one of the reviewed host binary pins.

```sh
CATE_DEV_SERVO_STAGE="$stage" CATE_DEV_PDF_STAGE="$bounded_assets/pdf" \
  cargo xtask dev --native --fresh
```
