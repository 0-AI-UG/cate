#!/usr/bin/env python3
"""Build the reviewed Servo browser host from current repository sources.

The driver chains the documented composition from pinned upstream archives:
the complete Syn replay, the routed surface and main resource outcome
attachments, the native pull and attachment-restricted PDF overlays, and the
scoped and expanded favicon overlays. Every download is verified before use.
The composition must match the retained v4 lock, source evidence and
first-party digests. Then public-sites.patch is applied, the yanked
pin-project-lite is repinned and the first-party crate sources of cate-browser
and its workspace dependencies are replaced by the committed sources at
--sources (default HEAD). The Servo
renderer lives in crates/cate-browser/src/servo/frame.rs. By default the
driver stops after the overlay. Pass --build to run the eight-target audit and
the locked offline host build. Pass --dry-run to check the local inputs
without fetching.
"""

import argparse
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tomllib
import urllib.request
import zipfile


FIXTURE = Path(__file__).resolve().parent
SPEC = spec_from_file_location("native_pull_sources", FIXTURE / "derive-native-pull-source-evidence.py")
SOURCES = module_from_spec(SPEC)
SPEC.loader.exec_module(SOURCES)
REPO = FIXTURE.parents[1]
REPORTS = REPO / "reports"
GIB = 1024 ** 3

# First-party revision whose sources reproduce the recorded v4 inputs
# (workspace compatibility 217). The composed digests below are checked.
REVISION = "d7aad61b1bf31839e17b0fe3df108ab420b6857f"
EXPORTED_PATHS = (".cargo", "Cargo.toml", "LICENSE", "assets", "config", "crates", "deny.toml",
                  "fixtures", "rust-toolchain.toml", "third_party", "xtask")

BUILD_ID = "servo-main-resource-outcome"
BUILD_FEATURE = "servo-scoped-favicon"
# Recovered from the retained arm64 metadata of the v4 build. The composed
# manifest digest in the first-party baseline verifies the exact line.
SCOPED_FEATURE_LINE = 'servo-scoped-favicon = ["servo-main-resource-outcome"]\n'
LOCK_STEPS = (
    ("attach-routed-surface", "db204e823997761655d0257a62990405a19d4db0fdbedbfc9a91d3dcef6aa22e"),
    ("attach-main-resource-outcome", "75389d48d879a6940ebdc9bfe4482fc90b447c5d8bc5cdc21e1413ac46e25202"),
)
CANDIDATE_LOCK = LOCK_STEPS[-1][1]
# After composition matches the reviewed v4 inputs, repin the registry
# packages that were yanked. The replacement versions retain the same
# licenses and resolved dependency edges.
YANKED_REPINS = (
    ("pin-project-lite", "0.2.17", "a89322df9ebe1c1578d689c92318e070967d1042b512afbe49518723f4e6d5cd",
     "0.2.19", "f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe"),
    ("serde", "1.0.229", "4148590afebada386688f18773da617792bf2ef03ffc1e4cbd2b1d45b023e0ba",
     "1.0.230", "8437a8b4601ee770ce0c773480d21c760ee62f8fd64acfa662c4ab70a984f7a9"),
    ("serde_core", "1.0.229", "67dca2c9c51e58a4791a4b1ed58308b39c64224d349a935ab5039aa360942a48",
     "1.0.230", "10d1b8f4d9b0d838d1d99669695e4f1624eee663c864b8082bf19e9ee97d9d28"),
    ("serde_derive", "1.0.229", "e7a5d71263a5a7d47b41f6b3f06ba276f10cc18b0931f1799f710578e2309348",
     "1.0.230", "b0ae7ca74a3d1f19b1f0505dd53c9be96d8f4b54175516764124da7422cfb85e"),
)
REPINNED_LOCK = "de3caddaf7709bc6cae1d11d465155eb562d68ae8c3974511c092c4783d937a8"
# First-party crates whose committed sources replace the v4 composition. Their
# manifests must still equal the exported revision's, so the audited lock holds.
OVERLAY_CRATES = ("cate-browser", "cate-protocol", "cate-foundation", "cate-model")
TEST_PROBE_FEATURE = "servo-test-probes"
PINNED_INPUTS = {
    # Retained evidence that the replay depends on (reports/ is not in Git).
    "servo-embedding-probe/compatibility-syn-final-candidate.Cargo.lock":
        "086e66ddf7d430e869fa26b612f0880890ca84bc4b5dc36bbd14d35cfde9924d",
    "rewrite-title-host-source-evidence.json":
        "ed3b4873c210b99677d92d5ef62823316caf5592eaa95cd7761045dfa28c3aaa",
    "browser-pdf-lane/2026-12-03-servo-favicon-source-evidence-r2-WRQTpv.json":
        "c81aa1e0dcb4df4326a9479cacfe74f7e9574527695dfaf4ef21d42728d12674",
    "browser-pdf-lane/2026-12-03-servo-followup-OexNCh-first-party-baseline.sha256":
        "df32f4e70d809e26d512f2bcff93b5c7ed3c5e665be41ff42a48c53445bb8bc2",
}
FIRST_PARTY = "browser-pdf-lane/2026-12-03-servo-followup-OexNCh-first-party-baseline.sha256"
SCOPED_EVIDENCE = "browser-pdf-lane/2026-12-03-servo-favicon-source-evidence-r2-WRQTpv.json"
TITLE_EVIDENCE = "rewrite-title-host-source-evidence.json"
SCOPED_PATCH_SHA256 = "8d306e88925806ab7e51de2a0c899b10455a93a7412cc1f5de6e2a848b8ecbf8"
DERIVE_MORE_PATCH_SHA256 = "ee7c3dc468521eaac3be124fb9099adcbbea2d57db205db8e5cd055ab8b4cf78"
SOURCE_EVIDENCE_SHA256 = "56e22cd0b1f8ee249575267c9966d753183198351be92e1267c1cf628f4a379b"
# What public websites need beyond the reviewed v4 sources.
PUBLIC_SITES_PATCH_SHA256 = "564dc2592e8957b05288be912f3cca5e80ea3eb12d7b7cad3d4b6111a4ad18e5"
PUBLIC_SITES_SOURCE_EVIDENCE_SHA256 = "23ec7e9c6601f7cbe342c0983b2fc461b8483f3d88ba3e047014b4781a82e0f7"
AUDIT_SHA256 = "3e80fd1c55ea546a7e2b6fa98a97ac1c1bb60462f5ebd230ad141ab93e8b1965"
EXTRA_LOCKED_SOURCES = ("servo-paint-api", "servo", "servo-constellation", "servo-constellation-traits")
SYN_SEEDS = (
    ("align-syn-owners", "compatibility-synstructure-candidate.Cargo.lock"),
    ("align-remaining-syn", "compatibility-syn-owners-candidate.Cargo.lock"),
)
FINAL_SYN_LOCK = "compatibility-syn-final-candidate.Cargo.lock"
# CMake and Ninja for the SpiderMonkey source build. Only the file names and
# digests are recorded, so --build requires a directory holding these files.
TOOL_WHEELS = {
    "cmake-4.2.3-py3-none-macosx_10_10_universal2.whl":
        "8604578dd087631b1c829315e78e6c81d9549708df2085c89722d5be6174a71f",
    "ninja-1.13.0-py3-none-macosx_10_9_universal2.whl":
        "fa2a8bfc62e31b08f83127d1613d10821775a0eb334197154c4d6067b7068ff1",
}
MOZJS_HELPERS = ("mozjs_normalizer_glue", "mozjs_locale_glue", "mozjs_properties_glue",
                 "mozjs_unicode_bidi_ffi", "mozjs_collator_glue")
MOZJS_VERSION = "153.6.0"
# The repinned build used a 5.1 GiB work tree and a 1.7 GiB Cargo home.
MIN_BUILD_FREE_GIB = 16


class Failure(Exception):
    pass


def require(condition, message):
    if not condition:
        raise Failure(message)


def digest(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def step(message):
    print(f"\n== {message}", flush=True)


def run(command, **kwargs):
    print("$ " + " ".join(str(part) for part in command), flush=True)
    subprocess.run([str(part) for part in command], check=True, **kwargs)


def python(script, *args, **kwargs):
    run([sys.executable, "-B", "-I", script, *args], **kwargs)


def free_gib():
    return shutil.disk_usage(REPO).free / GIB


def check_local_inputs():
    for relative, pin in PINNED_INPUTS.items():
        path = REPORTS / relative
        require(path.is_file(), f"missing retained input reports/{relative}")
        require(digest(path) == pin, f"reports/{relative} differs from its pin")
    commit = subprocess.run(["git", "-C", REPO, "rev-parse", "--verify", f"{REVISION}^{{commit}}"],
                            capture_output=True, text=True)
    require(commit.returncode == 0 and commit.stdout.strip() == REVISION,
            f"first-party revision {REVISION} is not available in this clone")
    for tool in ("git", "patch", "node"):
        require(shutil.which(tool), f"{tool} is required on PATH")


def export_sources(root):
    step(f"export first-party sources at {REVISION}")
    root.mkdir()
    archive = subprocess.Popen(["git", "-C", REPO, "archive", "--format=tar", REVISION, "--", *EXPORTED_PATHS],
                               stdout=subprocess.PIPE)
    with tarfile.open(fileobj=archive.stdout, mode="r|") as tar:
        tar.extractall(root, filter="data")
    require(archive.wait() == 0, "git archive failed")
    # Fixture scripts read retained evidence through ROOT/reports.
    (root / "reports").symlink_to(REPORTS, target_is_directory=True)
    (root / "target").mkdir()


def archive_pins(root):
    compose = root / "fixtures/servo-svg-alignment/compose.py"
    pins = {}
    for phase in ("synstructure-replay-pins", "syn-owner-pins", "remaining-syn-pins"):
        output = subprocess.run([sys.executable, "-B", "-I", compose, phase],
                                capture_output=True, text=True, check=True).stdout
        for key, pin in json.loads(output).items():
            require(pins.setdefault(key, pin)["sha256"] == pin["sha256"], f"{key}: conflicting pins")
    lock = tomllib.loads((REPORTS / "servo-embedding-probe" / FINAL_SYN_LOCK).read_text())
    for name in EXTRA_LOCKED_SOURCES:
        package, = (row for row in lock["package"] if row["name"] == name)
        key = f"{name}-{package['version']}"
        pins[key] = {"url": f"https://static.crates.io/crates/{name}/{key}.crate", "sha256": package["checksum"]}
    for key, pin in pins.items():
        require(pin["url"].startswith("https://") and len(pin["sha256"]) == 64, f"{key}: incomplete pin")
    return pins


def pdf_pins(root):
    bundle = json.loads((root / "assets/browser/pdf/bundle.json").read_bytes())
    return {Path(bundle[name]["url"]).name: bundle[name]
            for name in ("distribution", "font_source", "font_debian_source")}


def fetch(destination, name, pin, caches):
    path = destination / name
    for cache in caches:
        candidate = cache / name
        if candidate.is_file() and not candidate.is_symlink() and digest(candidate) == pin["sha256"]:
            shutil.copyfile(candidate, path)
            return "cache"
    partial = path.with_name(path.name + ".part")
    request = urllib.request.Request(pin["url"], headers={"User-Agent": "cate-rebuild-host"})
    try:
        with urllib.request.urlopen(request, timeout=120) as response, partial.open("wb") as output:
            shutil.copyfileobj(response, output)
    except OSError as error:
        partial.unlink(missing_ok=True)
        raise Failure(f"fetch failed for {pin['url']}: {error}") from error
    actual = digest(partial)
    if actual != pin["sha256"] or ("bytes" in pin and partial.stat().st_size != pin["bytes"]):
        partial.unlink()
        raise Failure(f"{pin['url']}: SHA-256 {actual} differs from pin {pin['sha256']}")
    partial.rename(path)
    return "fetched"


def fetch_all(work, root, caches):
    crates, pdf = work / "archives", work / "pdf-inputs"
    crates.mkdir()
    pdf.mkdir()
    counts = {"cache": 0, "fetched": 0}
    pins = archive_pins(root)
    step(f"verify {len(pins)} crate archives")
    for key, pin in sorted(pins.items()):
        counts[fetch(crates, f"{key}.crate", pin, caches)] += 1
    step("verify the three PDF.js inputs")
    for name, pin in pdf_pins(root).items():
        counts[fetch(pdf, name, pin, caches)] += 1
    print(f"verified archives: {counts['cache']} from caches, {counts['fetched']} downloaded")
    return crates, pdf


def apply_patch(directory, patch, pin):
    require(digest(patch) == pin, f"{patch.name} differs from its pin")
    with patch.open("rb") as source:
        run(["patch", "--batch", "--forward", "--fuzz=0", "--no-backup-if-mismatch", "-p1"],
            cwd=directory, stdin=source)


def compose(root, crates, pdf):
    fixtures = root / "fixtures/servo-svg-alignment"
    probe = REPORTS / "servo-embedding-probe"
    candidate = root / "target/candidate"
    workspace, lock = candidate / "workspace", candidate / "workspace/Cargo.lock"
    candidate.mkdir()
    compose_py = fixtures / "compose.py"
    common = ("--out", candidate, "--archives", crates)

    step("complete Syn replay with the retained audited locks")
    python(compose_py, "replay-synstructure", *common)
    for phase, seed in SYN_SEEDS:
        shutil.copyfile(probe / seed, lock)
        python(compose_py, phase, *common)
    shutil.copyfile(probe / FINAL_SYN_LOCK, lock)
    for directory in ("assets", "config"):
        shutil.copytree(root / directory, workspace / directory, symlinks=True)
    apply_patch(workspace, fixtures / "derive-more-syn3.patch", DERIVE_MORE_PATCH_SHA256)

    for phase, expected in LOCK_STEPS:
        step(phase)
        python(compose_py, phase, *common)
        require(digest(lock) == expected, f"{phase} lock {digest(lock)} differs from {expected}")

    step("native pull overlay")
    title = root / "target/title-stage"
    title.mkdir()
    shutil.copyfile(REPORTS / TITLE_EVIDENCE, title / "source-evidence.json")
    python(fixtures / "apply-native-pull.py", "--candidate", candidate, "--stage", title)

    step("attachment-restricted PDF overlay")
    inputs = {pin["url"]: pdf / name for name, pin in pdf_pins(root).items()}
    bundle = json.loads((root / "assets/browser/pdf/bundle.json").read_bytes())
    base = root / "target/pdf-base"
    base.mkdir()
    python(root / "assets/browser/pdf/stage.py",
           *(inputs[bundle[name]["url"]] for name in ("distribution", "font_source", "font_debian_source")),
           "--output", base / "pdf")
    attachments = root / "target/pdf-attachments"
    run(["node", root / "fixtures/pdf-viewer/stage-bounded-assets.mjs", "--base", base / "pdf",
         "--out", attachments, "--outline-fonts", "--block-attachment-content"])
    python(fixtures / "apply-bounded-pdf-host.py", "--candidate", candidate, "--bounded-assets", attachments,
           "--outline-fonts", "--block-attachment-content")

    step("scoped and expanded favicon overlays")
    apply_patch(candidate / "servo-src", fixtures / "scoped-favicon.patch", SCOPED_PATCH_SHA256)
    with (workspace / "crates/cate-browser/Cargo.toml").open("a") as manifest:
        manifest.write(SCOPED_FEATURE_LINE)
    # The expanded replay verifies every scoped tree against the retained
    # scoped evidence before it applies its own patch.
    scoped = root / "target/scoped-base"
    (scoped / "patched-sources").mkdir(parents=True)
    shutil.copyfile(REPORTS / SCOPED_EVIDENCE, scoped / "source-evidence.json")
    shutil.copyfile(lock, scoped / "Cargo.lock")
    evidence = json.loads((scoped / "source-evidence.json").read_bytes())
    for row in (evidence["selected_source_verified"], *evidence["verified_patched_sources"]):
        key = f"{row['name']}-{row['version']}"
        shutil.copytree(candidate / "servo-src" / key, scoped / "patched-sources" / key, symlinks=True)
    with (candidate / "source-evidence.json").open("wb") as output:
        python(fixtures / "derive-expanded-favicon-source-evidence.py", "--v4-stage", scoped,
               "--candidate", candidate, "--apply", stdout=output)
    shutil.rmtree(scoped)

    step("verify the composed candidate")
    require(digest(lock) == CANDIDATE_LOCK, f"final lock {digest(lock)} differs from {CANDIDATE_LOCK}")
    print(f"lock {CANDIDATE_LOCK}: OK")
    require(digest(candidate / "source-evidence.json") == SOURCE_EVIDENCE_SHA256,
            "patched source evidence differs from the v4 stage")
    print(f"source evidence {SOURCE_EVIDENCE_SHA256}: OK")
    for line in (REPORTS / FIRST_PARTY).read_text().splitlines():
        expected, relative = line.split("  ", 1)
        require(digest(workspace / relative) == expected, f"composed first-party {relative} differs from v4")
    print("16 composed first-party digests: OK")
    return candidate


def apply_public_sites(candidate):
    step("public websites overlay")
    patch = FIXTURE / "public-sites.patch"
    apply_patch(candidate / "servo-src", patch, PUBLIC_SITES_PATCH_SHA256)
    record = candidate / "source-evidence.json"
    evidence = json.loads(record.read_bytes())
    changed = {line.split("/")[1] for line in patch.read_text().splitlines() if line.startswith("+++ b/")}
    for row in (evidence["selected_source_verified"], *evidence["verified_patched_sources"]):
        key = f"{row['name']}-{row['version']}"
        if key in changed:
            row.update(SOURCES.source_tree(candidate / "servo-src" / key))
            changed.remove(key)
    require(not changed, f"the evidence has no row for {changed}")
    record.write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n")
    require(digest(record) == PUBLIC_SITES_SOURCE_EVIDENCE_SHA256,
            f"public websites source evidence {digest(record)} differs from its pin")
    print(f"source evidence {PUBLIC_SITES_SOURCE_EVIDENCE_SHA256}: OK")


def overlay_sources(candidate, revision):
    commit = subprocess.run(["git", "-C", REPO, "rev-parse", "--verify", f"{revision}^{{commit}}"],
                            capture_output=True, text=True)
    require(commit.returncode == 0, f"source revision {revision} is not a commit")
    commit = commit.stdout.strip()
    step(f"overlay first-party sources at {commit}")
    workspace = candidate / "workspace"
    manifests = [f"crates/{name}/Cargo.toml" for name in OVERLAY_CRATES]
    changed = subprocess.run(["git", "-C", REPO, "diff", "--name-only", REVISION, commit, "--", *manifests],
                             capture_output=True, text=True, check=True).stdout.split()
    require(not changed, f"first-party manifests changed since {REVISION}: {changed}; "
                         "recompose and re-audit the candidate")
    for name in OVERLAY_CRATES:
        shutil.rmtree(workspace / "crates" / name / "src")
    archive = subprocess.Popen(["git", "-C", REPO, "archive", "--format=tar", commit, "--",
                                *(f"crates/{name}/src" for name in OVERLAY_CRATES)], stdout=subprocess.PIPE)
    with tarfile.open(fileobj=archive.stdout, mode="r|") as tar:
        tar.extractall(workspace, filter="data")
    require(archive.wait() == 0, "git archive failed")
    print(f"first-party sources: {commit}")
    return commit


def repin_yanked(workspace, crates, caches):
    step("repin yanked crates")
    lock = workspace / "Cargo.lock"
    text = lock.read_text()
    for name, old, old_sum, new, new_sum in YANKED_REPINS:
        source = 'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
        before = f'name = "{name}"\nversion = "{old}"\n{source}checksum = "{old_sum}"\n'
        after = f'name = "{name}"\nversion = "{new}"\n{source}checksum = "{new_sum}"\n'
        require(text.count(before) == 1 and text.count(f'name = "{name}"\n') == 1,
                f"{name} {old} is not locked exactly once")
        text = text.replace(before, after)
        key = f"{name}-{new}"
        fetch(crates, f"{key}.crate",
              {"url": f"https://static.crates.io/crates/{name}/{key}.crate", "sha256": new_sum}, caches)
        print(f"{name} {old} -> {new}")
    lock.write_text(text)
    require(digest(lock) == REPINNED_LOCK, f"repinned lock {digest(lock)} differs from {REPINNED_LOCK}")
    manifest = workspace / "Cargo.toml"
    previous_serde = 'serde = { version = "=1.0.229", features = ["derive"] }'
    manifest_text = manifest.read_text()
    require(manifest_text.count(previous_serde) == 1, "unexpected Serde declaration in the v4 manifest")
    manifest.write_text(manifest_text.replace(previous_serde, previous_serde.replace("1.0.229", "1.0.230")))
    print(f"lock {REPINNED_LOCK}: OK")


def install_tools(work, wheels):
    tools = work / "tools"
    tools.mkdir()
    for name, pin in TOOL_WHEELS.items():
        wheel = wheels / name
        require(wheel.is_file() and digest(wheel) == pin, f"missing or changed tool wheel {wheel}")
        with zipfile.ZipFile(wheel) as archive:
            for member in archive.infolist():
                # CMake ships its binaries under cmake/data/bin, Ninja 1.13
                # under ninja-1.13.0.data/scripts.
                if ("/data/bin/" in member.filename or ".data/scripts/" in member.filename) \
                        and not member.is_dir():
                    target = tools / Path(member.filename).name
                    target.write_bytes(archive.read(member))
                    target.chmod(0o755)
    for tool in ("cmake", "ninja"):
        require((tools / tool).is_file(), f"{tool} is missing from its pinned wheel")
    return tools


def build(work, root, candidate, wheels, cargo_home, advisory_db, test_probes):
    workspace = candidate / "workspace"
    features = BUILD_FEATURE
    if test_probes:
        # Development and staging hosts keep the frame and surface probes that
        # stage-reviewed-release.py drives; release hosts reject them.
        with (workspace / "crates/cate-browser/Cargo.toml").open("a") as manifest:
            manifest.write(f"{TEST_PROBE_FEATURE} = []\n")
        features += f",{TEST_PROBE_FEATURE}"
    require(free_gib() >= MIN_BUILD_FREE_GIB, f"the full build needs at least {MIN_BUILD_FREE_GIB} GiB free")
    cargo_home = cargo_home.resolve()
    require(not cargo_home.exists() and REPO not in cargo_home.parents,
            "--cargo-home must be a new directory outside the repository checkout")
    tools = install_tools(work, wheels)
    env = dict(os.environ, CARGO_HOME=str(cargo_home), CARGO_TARGET_DIR=str(work / "build"),
               CATE_BUILD_ID=BUILD_ID, MOZJS_FROM_SOURCE="1", CARGO_INCREMENTAL="0",
               CARGO_PROFILE_DEV_DEBUG="0", PYTHON3=os.path.realpath(sys.executable),
               MOZBUILD_STATE_PATH=str(work / "mozbuild"),
               PATH=os.pathsep.join([str(tools), str(Path.home() / ".cargo/bin"), os.environ["PATH"]]))
    (work / "mozbuild").mkdir()
    cargo_home.mkdir(mode=0o700)

    step("fetch the locked graph into the private Cargo home")
    run(["cargo", "fetch", "--locked"], cwd=workspace, env=env)
    for name in MOZJS_HELPERS:
        manifests = list(cargo_home.glob(f"registry/src/*/{name}-{MOZJS_VERSION}/Cargo.toml"))
        require(len(manifests) == 1, f"expected one {name} {MOZJS_VERSION} manifest")
        for offline in ((), ("--offline",)):
            run(["cargo", "metadata", "--locked", *offline, "--format-version", "1",
                 "--manifest-path", manifests[0]], cwd=manifests[0].parent, env=env, stdout=subprocess.DEVNULL)

    step("eight-target dependency audit")
    advisory = workspace / "target/advisory-db"
    advisory.mkdir(parents=True)
    shutil.copytree(advisory_db, advisory / advisory_db.name, symlinks=True)
    # The exported revision predates the repin, so run the checkout's audit.
    python(FIXTURE / "audit-approved-candidate.py", root, workspace,
           work / "audit", "--main-resource-outcome", "--repinned-yanked", env=env)
    require(digest(work / "audit/audit.json") == AUDIT_SHA256, "audit receipt differs from the repinned v4 audit")

    step("locked offline host build")
    with (work / "artifacts.jsonl").open("w") as artifacts:
        run(["cargo", "build", "--locked", "--offline", "-j", os.environ.get("CARGO_BUILD_JOBS", "1"),
             "-p", "cate-browser",
             "--bin", "cate-browser-host", "--features", features,
             "--message-format=json-render-diagnostics"], cwd=workspace, env=env, stdout=artifacts)
    with (work / "metadata.json").open("w") as metadata:
        run(["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
             "--filter-platform", "aarch64-apple-darwin", "--features", f"cate-browser/{BUILD_FEATURE}"],
            cwd=workspace, env=env, stdout=metadata)
    host = work / "build/debug/cate-browser-host"
    print(f"host {digest(host)}")
    return host


def print_next_steps(work, root, candidate, host):
    print(f"""
Next, from {root}, collect host notices and stage the reviewed release
(release-source-evidence.md, pull-native.md). $title_stage, $servo_notice and
the empty $stage are prepared as documented there.

cargo xtask browser-host-notices --candidate {candidate / 'workspace'} \\
  --artifacts {work / 'artifacts.jsonl'} --metadata {work / 'metadata.json'} \\
  --binary {host} > "$browser_notices"
python3 -B fixtures/servo-svg-alignment/stage-reviewed-release.py \\
  --native-pull --dev-attachment-pdf --expanded-favicon-base "$v4_png_stage" \\
  --title-stage "$title_stage" --candidate {candidate} --out "$stage" \\
  --host {host} --audit {work / 'audit/audit.json'} \\
  --registry-archives "$title_stage/registry" --source-archives {work / 'archives'} \\
  --servo-notice "$servo_notice" --browser-host-notices "$browser_notices" \\
  --frame-log "$frame_log"
""")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--work", required=True, type=Path,
                        help="new private directory under target/ for archives, sources and the candidate")
    parser.add_argument("--archive-cache", action="append", type=Path, default=[],
                        help="directory of verified archives to copy before downloading (repeatable)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--dry-run", action="store_true", help="check local inputs and list pins, without fetching")
    mode.add_argument("--build", action="store_true", help="after composing, run the locked offline host build")
    parser.add_argument("--tool-wheels", type=Path, help="directory with the pinned CMake and Ninja wheels")
    parser.add_argument("--cargo-home", type=Path, help="new private Cargo home outside the checkout")
    parser.add_argument("--advisory-db", type=Path, help="pinned RustSec checkout (default: under target/advisory-db)")
    parser.add_argument("--sources", default="HEAD", help="commit whose first-party sources are built (default HEAD)")
    parser.add_argument("--test-probes", action="store_true",
                        help=f"build with {TEST_PROBE_FEATURE}, required by stage-reviewed-release.py")
    args = parser.parse_args()
    if args.build and not (args.tool_wheels and args.cargo_home):
        parser.error("--build requires --tool-wheels (no download URL is recorded for them) and --cargo-home")
    work = args.work.resolve()
    require((REPO / "target").resolve() in work.parents and not work.exists(),
            "--work must be a new directory under target/")
    advisory_db = args.advisory_db
    if args.build and advisory_db is None:
        found = list((REPO / "target/advisory-db").glob("*/.git"))
        require(len(found) == 1, "pass --advisory-db; no single pinned checkout under target/advisory-db")
        advisory_db = found[0].parent
    print(f"free space before: {free_gib():.1f} GiB")
    check_local_inputs()
    if args.dry_run:
        pins = {**archive_pins(REPO), **pdf_pins(REPO)}
        for name, pin in sorted(pins.items()):
            print(f"{pin['sha256']}  {pin['url']}")
        print(f"local inputs verified; {len(pins)} pinned archives; nothing fetched")
        return
    work.mkdir(mode=0o700)
    root = work / "src"
    export_sources(root)
    crates, pdf = fetch_all(work, root, [path.resolve() for path in args.archive_cache])
    candidate = compose(root, crates, pdf)
    apply_public_sites(candidate)
    repin_yanked(candidate / "workspace", crates, [path.resolve() for path in args.archive_cache])
    overlay_sources(candidate, args.sources)
    if not args.build:
        print(f"\ncandidate composed and overlaid at {candidate}; rerun with --build to compile the host")
        print(f"free space after: {free_gib():.1f} GiB")
        return
    host = build(work, root, candidate, args.tool_wheels.resolve(), args.cargo_home, advisory_db.resolve(),
                 args.test_probes)
    print_next_steps(work, root, candidate, host)
    print(f"free space after: {free_gib():.1f} GiB")


if __name__ == "__main__":
    try:
        main()
    except (Failure, subprocess.CalledProcessError, OSError, KeyError, ValueError) as error:
        print(f"rebuild-host: {error}", file=sys.stderr)
        sys.exit(1)
