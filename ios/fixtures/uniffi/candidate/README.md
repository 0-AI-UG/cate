# UniFFI dependency candidate

Run `bash ios/fixtures/uniffi/run.sh --candidate-policy` on Apple Silicon
with the workspace's pinned Rust toolchain, cargo-deny and advisory snapshot.
It resolves the published generator first, validates its package pins, and
checks the four source archives against `crate-sha256.txt` before applying
these patches to an isolated copy. The policy run checks the iOS device,
iOS simulator, and macOS generator graphs with the workspace's `deny.toml`.

- `syn3.patch` aligns the UniFFI procedural macros and Scroll derive with
  the workspace's Syn version.
- `askama-toml.patch` replaces Askama derive's unmaintained Basic TOML parser
  with the workspace's pinned TOML dependency.

Run `bash ios/fixtures/uniffi/run.sh --policy` to audit the published
packages. The candidate policy mode performs dependency resolution and
policy validation. Simulator execution is a separate fixture.

## Generated binding probe

Run `bash ios/fixtures/uniffi/run.sh --candidate-host-probe` on Apple Silicon
with the pinned Rust toolchain and the macOS, iOS device, and iOS Simulator SDKs.
It applies the reviewed patches in scratch, builds the isolated host runtime
and generator, and records SHA-256 digests for the generated Swift source,
C header, and module map. The probe links the Swift navigation fixture to the
Rust library and runs its navigation and handle-ownership assertions on macOS.
It also typechecks the generated interface against both iOS SDKs at the iOS
26.0 deployment target. Device linking, simulator execution, and dependency
policy have separate gates.

Run `bash ios/fixtures/uniffi/run.sh --candidate-simulator-probe` with an
installed iOS 26.5 simulator runtime. It also builds the patched iOS
simulator library, verifies native linking, and runs the navigation
and UIKit assertions in a disposable iPhone 17 Pro simulator. The
command logs the generated interface and library digests. The report
directory retains the UIKit result and screenshot. The simulator and
build scratch are removed after the run.

Run `bash ios/fixtures/uniffi/run.sh --candidate-xcframework-probe` to
assemble temporary arm64 device and simulator slices into an XCFramework.
The fixture verifies both slice declarations, packaged archive bytes,
and generated headers. It links the UIKit consumer against the device
slice and runs the navigation tests and UIKit app against the simulator
slice. The fixture logs hashes and removes the packaged scratch output
after the run. Physical-device execution and release approval are
separate gates.

## Source and notice review

Run `bash ios/fixtures/uniffi/run.sh --candidate-source-review` to create a
review bundle under `target/`. The command needs HTTPS access and Python
3.11 or later. It verifies the eight published UniFFI archives against the
fixture pins and the upstream revision declared by each archive. It also
compares published source, documentation, and templates with that revision.
The published archives omit the MPL license text, so the bundle retains
the verified root license from the same upstream revision.

The bundle includes the original archives and candidate source for the
eight UniFFI packages and the two supporting patched packages. It retains
both patches and a manifest recording the exact modified files. The
manifest also records the Swift, header, and module map templates in the
generator because generated bindings incorporate material from those templates.

Run `bash ios/fixtures/uniffi/run.sh --verify-candidate-source-review <bundle>`
to replay the review offline from the retained archives. The verifier checks
the archive pins, reapplies the checked-in patches in scratch, and compares
the complete source inventory, license, patches, and manifest. It requires
Python 3.11 or later and `/usr/bin/patch`, with no Cargo build or simulator.

The candidate policy audit rejects six MPL packages in each iOS runtime
graph and eight in the macOS generator graph. Release review still needs the
actual compiled and generated outputs, recipient access to the corresponding
source and modifications, and package-specific policy approval. The source
review bundle provides evidence for that review.
[Mozilla Public License 2.0](https://www.mozilla.org/en-US/MPL/2.0/) ·
[Mozilla distribution FAQ](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)
