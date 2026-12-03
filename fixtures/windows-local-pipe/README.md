# Windows local named-pipe probe

Run `python fixtures/windows-local-pipe/run.py` from the repository with
Python 3.12 or newer and the pinned Rust toolchain on native x86_64 Windows.
The [Windows workflow](../../.github/workflows/windows-local-pipe-probe.yml)
runs when probe inputs change on `rewrite/rust` or in a pull request. It
retains a log for every run and requests a JSON report and sibling executable
with `--report`.

The runner verifies the SHA-256 of the [published Tokio 1.54.1 archive](https://static.crates.io/crates/tokio/tokio-1.54.1.crate),
applies the patch in a temporary `target/` directory and runs the locked
fixture. Upstream code is covered by the [Tokio license](TOKIO-LICENSE).
The patch keeps raw Windows calls inside Tokio and gives the fixture safe
methods for creating an owner-only pipe and verifying a dialed handle. The
fixture sources and Cargo templates remain outside the shipping dependency
graph.

Run `python fixtures/windows-local-pipe/run.py --source-review` on any host
to reproduce the source evidence. Add `--archive PATH` to use a local archive.
The JSON records the upstream revision, archive and patch digests, before and
after digests of the four reviewed paths, the retained license digest, and
the count of fixture registry packages verified against the workspace lock.
The fixture rejects unknown changed paths, a mismatched archive or license
text, and missing or different workspace registry pins.
Native runs perform this review on the same scratch source they compile.

The tests cover overlapping connections, cancellation of a pending accept
and a busy dial, recovery when a client closes before accept, continuous
first-instance ownership, rejection of a default ACL, invalid local addresses
and reacquisition after abruptly terminating the pipe owner.
The runner requires the pinned native Windows toolchain and a passing result
for each of the five native tests. Windows reports the process and system
architecture through `IsWow64Process2` before the fixture builds. The ignored
process fixture runs as the endpoint owner during the process exit test.
Cargo builds the test without running it. The runner selects the fixture's
library test executable from Cargo's artifact metadata, checks its AMD64 PE32+
headers, and launches it directly.

The JSON report records the native architecture, pinned compiler release,
source fingerprints, Tokio source review, the executable's size, architecture
and SHA-256 digest, and the complete libtest result.
The runner requires a single suite with five passes, the ignored owner helper,
and a matching summary. It writes the report after Cargo succeeds and the
source fingerprints have been rechecked. Compare a report from a trusted job to
this checkout offline with `python fixtures/windows-local-pipe/run.py
--verify-report REPORT --archive tokio-1.54.1.crate`. Keep the sibling `.exe`
with the report. Replay reads its headers and digest and checks the retained
suite. Earlier report schemas use the matching fixture checkout.

Run `python3 -B fixtures/windows-local-pipe/run.test.py -v` to test the suite
evidence gate on any host with Python 3.12 or newer.
