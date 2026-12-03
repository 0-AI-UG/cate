import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tarfile
import tempfile
import tomllib


CANDIDATE = Path(__file__).resolve().parent
REVISION = "7bc621ee9d0d15371d792612707ba5ed4111f950"
UPSTREAM_ARCHIVE = f"https://codeload.github.com/mozilla/uniffi-rs/tar.gz/{REVISION}"
UPSTREAM_DIGEST = "d2f63c43231910299d6d7e55df237b67768325b69f29db59e64c933c6def8c12"
LICENSE_DIGEST = "1f256ecad192880510e84ad60474eab7589218784b9a50bc7ceee34c2b91f1d5"
RUNTIME = {
    "uniffi", "uniffi_core", "uniffi_internal_macros", "uniffi_macros",
    "uniffi_meta", "uniffi_pipeline",
}
MPL = RUNTIME | {"uniffi_bindgen", "uniffi_udl"}
PATCHES = ("syn3.patch", "askama-toml.patch")
PATCH_SUPPORT = {"askama_derive", "scroll_derive"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def obtain_archive(destination, url, expected, retained_archives):
    if retained_archives is None:
        subprocess.run([
            "/usr/bin/curl", "-q", "--fail", "--silent", "--show-error", "--location",
            "--proto", "=https", "--proto-redir", "=https", "--max-time", "60",
            "--output", destination, url,
        ], check=True)
    else:
        shutil.copyfile(retained_archives / destination.name, destination)
    if digest(destination.read_bytes()) != expected:
        raise ValueError(f"Archive digest changed for {destination.name}")


def archive_files(path, root):
    files = {}
    with tarfile.open(path, "r:gz") as archive:
        for member in archive:
            name = PurePosixPath(member.name)
            if not name.parts or name.parts[0] != root or ".." in name.parts:
                raise ValueError(f"Unexpected archive path {member.name}")
            if member.isdir():
                continue
            relative = name.relative_to(root).as_posix()
            if not member.isfile() or relative == "." or relative in files:
                raise ValueError(f"Unexpected archive member {member.name}")
            with archive.extractfile(member) as source:
                files[relative] = source.read()
    return files


def compare_upstream(name, crate, upstream):
    provenance = json.loads(crate[".cargo_vcs_info.json"])
    if provenance["git"]["sha1"] != REVISION or provenance["path_in_vcs"] != name:
        raise ValueError(f"Published source origin changed for {name}")
    if tomllib.loads(crate["Cargo.toml"].decode())["package"]["license"] != "MPL-2.0":
        raise ValueError(f"Expected MPL-2.0 manifest for {name}")
    equivalent = {"Cargo.toml.orig": f"{name}/Cargo.toml", "README.md": "README.md"}
    cargo_generated = {"Cargo.toml", "Cargo.lock", ".cargo_vcs_info.json"}
    for path, content in crate.items():
        reference = equivalent.get(path, f"{name}/{path}")
        if path not in cargo_generated and upstream.get(reference) != content:
            raise ValueError(f"Source differs from upstream: {name}/{path}")
    return len(crate) - len(cargo_generated)


def build_bundle(bundle, retained_archives=None):
    archives = bundle / "archives"
    source = bundle / "candidate-source"
    patches = bundle / "patches"
    for path in (archives, source, patches):
        path.mkdir()
    upstream_path = archives / "uniffi-rs.tar.gz"
    obtain_archive(upstream_path, UPSTREAM_ARCHIVE, UPSTREAM_DIGEST, retained_archives)
    upstream = archive_files(upstream_path, f"uniffi-rs-{REVISION}")
    license_text = upstream["LICENSE"]
    if digest(license_text) != LICENSE_DIGEST:
        raise ValueError("The upstream UniFFI license digest changed")
    (bundle / "LICENSE-MPL-2.0").write_bytes(license_text)

    pins = dict(
        (name, (version, checksum))
        for name, version, checksum in map(
            str.split, (CANDIDATE.parent / "crate-sha256.txt").read_text().splitlines()
        )
    )
    originals = {}
    packages = []
    templates = {}
    for name in sorted(MPL | PATCH_SUPPORT):
        version, checksum = pins[name]
        folder = f"{name}-{version}"
        archive = archives / f"{folder}.crate"
        url = f"https://static.crates.io/crates/{name}/{folder}.crate"
        obtain_archive(archive, url, checksum, retained_archives)
        crate = archive_files(archive, folder)
        originals[folder] = crate
        if name in MPL:
            matches = compare_upstream(name, crate, upstream)
            packages.append({
                "package": name,
                "version": version,
                "archive": f"archives/{archive.name}",
                "archive_url": url,
                "archive_sha256": checksum,
                "candidate_source": f"candidate-source/{folder}",
                "matched_upstream_files": matches,
                "graphs": (["ios-device", "ios-simulator"] if name in RUNTIME else [])
                + ["macos-generator"],
            })
        if name == "uniffi_bindgen":
            templates = {
                path: digest(content) for path, content in crate.items()
                if path.startswith("src/bindings/swift/templates/")
            }
        for path, content in crate.items():
            target = source / folder / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(content)

    patch_digests = {}
    for name in PATCHES:
        patch = patches / name
        shutil.copyfile(CANDIDATE / name, patch)
        patch_digests[name] = digest(patch.read_bytes())
        with patch.open("rb") as changes:
            subprocess.run(
                ["/usr/bin/patch", "-d", source, "-F", "0", "-f", "-p1"],
                stdin=changes, check=True,
            )

    modified = {}
    expected_files = {
        f"{folder}/{path}" for folder, files in originals.items() for path in files
    }
    actual_files = {
        path.relative_to(source).as_posix() for path in source.rglob("*") if path.is_file()
    }
    if expected_files != actual_files:
        raise ValueError("Candidate patches changed the source inventory")
    for folder, files in originals.items():
        for path, content in files.items():
            updated = (source / folder / path).read_bytes()
            if updated != content:
                modified[f"{folder}/{path}"] = {
                    "original_sha256": digest(content),
                    "candidate_sha256": digest(updated),
                }
    manifest = {
        "upstream": {
            "revision": REVISION,
            "archive_url": UPSTREAM_ARCHIVE,
            "archive_sha256": UPSTREAM_DIGEST,
            "license": "MPL-2.0",
            "license_sha256": LICENSE_DIGEST,
        },
        "packages": packages,
        "candidate_patches": patch_digests,
        "modified_files": modified,
        "swift_binding_templates": templates,
    }
    (bundle / "source-review.json").write_text(json.dumps(manifest, indent=2) + "\n")


def bundle_entries(bundle):
    if bundle.is_symlink() or not bundle.is_dir():
        raise ValueError("Expected a source review bundle directory")
    entries = {}
    for path in bundle.rglob("*"):
        name = path.relative_to(bundle).as_posix()
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ValueError(f"Unexpected bundle entry: {name}")
        entries[name] = path
    return entries


def verify_bundle(bundle, target):
    actual = bundle_entries(bundle)
    if "archives" not in actual or not actual["archives"].is_dir():
        raise ValueError("Missing source review archives directory")
    with tempfile.TemporaryDirectory(prefix="mobile-uniffi-source-replay.", dir=target) as directory:
        replay = Path(directory)
        build_bundle(replay, retained_archives=actual["archives"])
        expected = bundle_entries(replay)
        if actual.keys() != expected.keys():
            missing = sorted(expected.keys() - actual.keys())
            extra = sorted(actual.keys() - expected.keys())
            raise ValueError(f"Bundle inventory changed (missing: {missing}, extra: {extra})")
        for name, path in sorted(expected.items()):
            if path.is_dir() != actual[name].is_dir():
                raise ValueError(f"Bundle entry type changed: {name}")
            if path.is_file() and path.read_bytes() != actual[name].read_bytes():
                raise ValueError(f"Bundle entry changed: {name}")


def main():
    parser = argparse.ArgumentParser(description="Build or verify a UniFFI source review bundle.")
    parser.add_argument("--verify", type=Path, metavar="BUNDLE")
    args = parser.parse_args()
    target = CANDIDATE.parents[3] / "target"
    target.mkdir(exist_ok=True)
    if args.verify is not None:
        try:
            verify_bundle(args.verify, target)
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            parser.exit(1, f"UniFFI source review did not verify: {error}\n")
        print(f"Verified UniFFI candidate source review: {args.verify}")
        return

    bundle = Path(tempfile.mkdtemp(prefix="mobile-uniffi-source-review.", dir=target))
    try:
        build_bundle(bundle)
    except BaseException:
        shutil.rmtree(bundle)
        raise
    print(f"UniFFI candidate source review: {bundle}")


if __name__ == "__main__":
    main()
