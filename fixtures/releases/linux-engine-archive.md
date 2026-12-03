# Linux portable engine archive smoke

The [Linux workflow](../../.github/workflows/linux-engine-archive.yml) builds the
headless release artifacts and their dependency notices on x86_64 Ubuntu 24.04.
The smoke script uses an ephemeral signing key, verifies and installs the archive
through xtask, and starts the installed engine with its archived skill catalog.
The installer must reject a one-byte change to the signed payload and leave the
installation directory empty. After restoring the byte, the script checks the
original digest and retries the same install command successfully.
The fixture retains the byte, size, and digest observations for all three
payload states, the failed command outcome, the install root contents, and the
successful receipt in `archive-installation.json`.
Before the regular boot, the installed engine must reject a copy of its bundled
catalog with a changed `skills/cate-cli/SKILL.md`. The installed archive stays
intact, and the engine reaches readiness with the original catalog.
After each startup it checks the owner-private Unix socket, negotiates the
exact installed build, receives its version RPC, and verifies that the
unadmitted connection cannot read the workspace document. It rejects a
competing startup without changing the live socket or registration, then
kills the owned runtime.
The next start must recover its socket with the same workspace identity and
a fresh epoch, preserve the activity lock and retained data, and shut down
cleanly. The installed CLI and engine must agree on the compiled build identity.
After shutdown, reinstalling the exact signed archive must reuse the installed
directory and binaries. The fixture then changes one byte in the installed
dependency notices. Reinstalling must refuse the changed installation and leave
those bytes, the file identities, and their modes intact.

Run `python3 -B fixtures/releases/linux-engine-archive.py --help` to use the
script with existing fixture builds. Use `cargo xtask build-engine --target
x86_64-unknown-linux-gnu --release --build-id cate-linux-fixture-local
--dependency-notices` to build the inputs and emit their matching notices. The
script also takes the xtask executable and the pinned compiler path from
`rustup which rustc`. It requires system OpenSSL and GNU readelf.

The portable x86-64 engine archive declares Ubuntu 24.04 LTS with glibc
2.39 in the [archive release configuration](../../config/linux-engine-archive.json).
The native smoke requires the runner's OS release identity and glibc
major/minor to match that configuration.
[Ubuntu 24.04 release notes](https://documentation.ubuntu.com/release-notes/24.04/#toolchain-upgrades)

Before executing the release inputs, the fixture checks each binary's ELF
header, GNU loader, shared-library references, version requirements, and
mandatory x86 ISA notes using
[GNU readelf](https://sourceware.org/binutils/docs/binutils/readelf.html). It
rejects build-time library search paths, path-qualified dependencies, and
glibc requirements above the declared baseline. An x86 ISA needed note can declare
the generic x86-64 baseline. An absent or empty note adds no ISA requirement.
The gate rejects higher and unknown required ISA levels. Packed relative
relocations need the complete DT_RELR tag set and the `GLIBC_ABI_DT_RELR` dependency on
`libc.so.6`, which raises the loader floor to at least glibc 2.36. Private
and unknown glibc version requirements are refused. The installed byte
digests must match the inspected inputs.
[glibc loader change](https://sourceware.org/pipermail/glibc-cvs/2022q2/078142.html)
[glibc 2.36 release announcement](https://lists.gnu.org/archive/html/info-gnu/2022-08/msg00000.html)

The reports retain the raw ELF diagnostics, required libraries, highest
numeric glibc symbol version, effective loader floor, packed relocation
status, nonnumeric glibc tags, mandatory x86 ISA levels, and the runner's
kernel and glibc version. Schema 8 also binds the release configuration and
the runner's `/etc/os-release` contents. Replay verifies both runner identity
and the ELF loader floor before accepting the report.
The smoke result also binds the retained diagnostic files,
dependency notices, current fixture, and checkout pins. The workflow requires
the build named by its commit and replays the evidence after the smoke passes.

Run the replay from a checkout with matching pins, supplying the build identity
from the corresponding CI run or local build.

```sh
python3 -B fixtures/releases/linux-engine-archive.py \
  --verify-report reports/linux-engine-archive/smoke \
  --expect-build "cate-linux-fixture-$GITHUB_SHA"
```

Replay validates the retained ELF headers for little-endian x86_64 executables,
recomputes the GNU ELF requirements, and checks the notice header against the
recorded binary and lock digests. It checks both runtimes' readiness,
hello, version reply, and workspace-access denial in `runtime-protocol.json`
against the recorded build identity and recovery epochs. Each format-2 runtime
registration must name the fixture workspace and match the independently observed
socket device, inode, and change time. The same record retains process exit codes,
the socket observed after the competing start and forced stop, the new socket
after recovery, and socket removal after clean shutdown. It also records the
activity lock identity and the exact retained test data digest across both boots.
Replay checks the install reply, member identities, and notice digests
in `installation-retry.json`, along with the rejection logs. Replay runs on any
host with Python 3.11 or newer. It checks the recorded one-byte change, payload
restoration, and empty installation root after refusal. It also requires that
the restored payload and later reinstall name the same installed directory.
Historical reports replay with their matching fixture checkout. Current
baseline acceptance requires schema 8 and a successful native run on the
declared image. Distribution packages and other Linux targets have separate gates.

Run `python3 -B fixtures/releases/linux-engine-archive.test.py -v` for
host-independent replay regression tests.
