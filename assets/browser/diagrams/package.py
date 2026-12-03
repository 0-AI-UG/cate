#!/usr/bin/env python3
"""Stage or verify the offline desktop diagram packaging candidate."""

import argparse
import json
from pathlib import Path, PurePosixPath
import sys
import tarfile
import tempfile
from urllib.parse import quote

sys.dont_write_bytecode = True
from stage import HERE, mermaid_source_packages, output_path, pinned_members, sha256, stage_resources


PAYLOAD = "assets/browser/diagrams"
MANIFEST = "assets/manifest.json"
NOTICE_LOCK = HERE / "mermaid-notices.json"
PENDING = ["mermaid-elk-corresponding-source-review", "mathjax-stix2-glyph-source-review"]
MAX_STAGED_BYTES = 8 * 1024 * 1024


def require(condition, message):
    if not condition:
        raise ValueError(message)


def archive_source(url, member):
    return url + "#" + quote("package/" + member)


def asset(target, path, source, license, license_file):
    return {
        "path": path,
        "sha256": sha256((target / path).read_bytes()),
        "source": source,
        "license": license,
        "license_file": license_file,
        "license_sha256": sha256((target / license_file).read_bytes()),
    }


def mermaid_notices(target, mermaid, source_map, archives, notice_lock):
    packages = notice_lock["packages"]
    require(notice_lock["schema"] == 1, "unsupported Mermaid component notice lock")
    given = [(package["name"], package["version"]) for package in packages]
    require(sorted(given) == mermaid_source_packages(source_map, mermaid), "Mermaid notice inventory differs from the pinned source map")

    prefix = f"assets/licenses/mermaid-{mermaid['version']}"
    mermaid_license = f"{PAYLOAD}/resources/mermaid/LICENSE"
    sections = [(f"Mermaid {mermaid['version']} LICENSE", (target / mermaid_license).read_bytes())]
    assets = []
    licenses = {"MIT"}
    for package in packages:
        name, version = package["name"], package["version"]
        license = package["license"]
        licenses.add(f"({license})" if " OR " in license and not license.startswith("(") else license)
        notices = {
            entry["member"].removeprefix("package/"): entry
            for entry in package["notices"]
        }
        require(notices and len(notices) == len(package["notices"]), f"{name} {version}: missing or duplicate notices")
        archive = archives / f"{package['sha256']}.tgz"
        members = {name: entry.get("member_sha256", entry["sha256"]) for name, entry in notices.items()}
        for member, contents in pinned_members(archive, package, members).items():
            label = PurePosixPath(member).name
            section = notices[member].get("section")
            if section:
                marker = f"\n## {section}\n".encode()
                require(contents.count(marker) == 1, f"{name} {version}: expected an exact notice section")
                _, heading, body = contents.partition(marker)
                contents = heading[1:] + body
                require(sha256(contents) == notices[member]["sha256"], f"{name} {version}: notice section digest differs")
                label = f"{section.upper()}.md"
            relative = f"{prefix}/{name}/{version}/{label}"
            path = target / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("xb") as output:
                output.write(contents)
            sections.append((f"{name} {version} {member}", contents))
            assets.append(asset(target, relative, archive_source(package["tarball"], member), license, relative))

    notice_file = f"{prefix}/THIRD-PARTY-NOTICES.txt"
    (target / notice_file).write_bytes(b"".join(
        title.encode() + b"\n" + contents + b"\n\n" for title, contents in sections
    ))
    assets.extend([
        asset(target, mermaid_license, archive_source(mermaid["source"], "LICENSE"), "MIT", mermaid_license),
        asset(target, f"{PAYLOAD}/resources/mermaid/mermaid.min.js",
              archive_source(mermaid["source"], "dist/mermaid.min.js"),
              " AND ".join(sorted(licenses)), notice_file),
    ])
    return assets


def mathjax_assets(target, mathjax):
    anchor = f"{PAYLOAD}/resources"
    mathjax_license = f"{anchor}/mathjax/LICENSE"
    stix = mathjax["stix_notice"]
    stix_license = f"{anchor}/font/{stix['file']}"
    font = mathjax["inputs"]["font"]
    font_notice = f"assets/licenses/mathjax-stix2-{font['version']}/SVG-GLYPH-NOTICES.txt"
    path = target / font_notice
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(
        b"MathJax component license\n" + (target / mathjax_license).read_bytes()
        + b"\n\nSTIX upstream notice\n" + (target / stix_license).read_bytes()
    )
    rows = [asset(target, stix_license, stix["source"], "OFL-1.1", stix_license)]
    for name, pin in mathjax["inputs"].items():
        license = pin["license"]
        notice = mathjax_license
        if name == "font":
            license += " AND OFL-1.1"
            notice = font_notice
        for member in pin["members"]:
            rows.append(asset(target, f"{anchor}/{name}/{member}",
                              archive_source(pin["source"], member), license, notice))
    return rows


def verify(target, pin):
    require(target.is_dir() and not target.is_symlink(), "expected a regular diagram stage directory")
    assets_dir = target / "assets"
    require(assets_dir.is_dir() and not assets_dir.is_symlink(), "expected a regular diagram assets directory")
    manifest = target / MANIFEST
    require(not manifest.is_symlink() and manifest.is_file(), "expected the regular diagram asset manifest")
    require(manifest.stat().st_size <= MAX_STAGED_BYTES, "diagram stage manifest exceeds its limit")
    data = manifest.read_bytes()
    require(sha256(data) == pin["overlay_sha256"], "diagram stage manifest differs from the pin")
    overlay = json.loads(data)
    assets = overlay["assets"]
    require(overlay["schema"] == 2 and overlay["pending"] == PENDING, "diagram candidate gates differ")
    require(len(assets) == pin["asset_count"], "diagram candidate asset count differs")
    files = {MANIFEST: pin["overlay_sha256"]}
    for row in assets:
        for path, digest in ((row["path"], row["sha256"]), (row["license_file"], row["license_sha256"])):
            require(files.setdefault(path, digest) == digest, f"conflicting digest for {path}")
    directories = {parent.as_posix() for name in files for parent in PurePosixPath(name).parents}
    for entry in target.rglob("*"):
        name = entry.relative_to(target).as_posix()
        require(not entry.is_symlink(), f"unexpected diagram stage symlink {name}")
        require(
            (entry.is_file() and name in files) or (entry.is_dir() and name in directories),
            f"unexpected diagram stage path {name}",
        )
    for name, digest in files.items():
        path = target / name
        require(
            path.is_file() and path.stat().st_size <= MAX_STAGED_BYTES and sha256(path.read_bytes()) == digest,
            f"diagram stage asset differs: {name}",
        )
    return {"assets": len(assets), "files": len(files), "overlay_sha256": pin["overlay_sha256"], "pending": PENDING}


def package(args, pin):
    lock = NOTICE_LOCK.read_bytes()
    require(sha256(lock) == pin["mermaid_notice_lock_sha256"], "Mermaid notice lock differs from the pin")
    output = output_path(args.output)
    with tempfile.TemporaryDirectory(prefix="diagram-package-", dir=output.parent) as work:
        scratch = Path(work)
        mermaid, mathjax, source_map = stage_resources(
            args.mermaid, args.mathjax, args.stix, scratch / PAYLOAD / "resources", source_map=True
        )
        assets = mermaid_notices(scratch, mermaid, source_map, args.notice_archives, json.loads(lock))
        assets.extend(mathjax_assets(scratch, mathjax))
        overlay = {"schema": 2, "assets": sorted(assets, key=lambda row: row["path"]), "pending": PENDING}
        (scratch / MANIFEST).write_bytes((json.dumps(overlay, indent=2) + "\n").encode())
        report = verify(scratch, pin)
        output.mkdir()
        try:
            (scratch / "assets").rename(output / "assets")
        except OSError:
            output.rmdir()
            raise
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    stage = commands.add_parser("stage")
    stage.add_argument("mermaid", type=Path)
    stage.add_argument("mathjax", type=Path)
    stage.add_argument("stix", type=Path)
    stage.add_argument("--notice-archives", type=Path, required=True)
    stage.add_argument("--output", type=Path, required=True)
    check = commands.add_parser("verify")
    check.add_argument("candidate", type=Path)
    check.add_argument(
        "--require-complete",
        action="store_true",
        help="fail the distribution gate if the verified manifest has pending reviews",
    )
    args = parser.parse_args()
    try:
        pin = json.loads((HERE / "packaging.json").read_bytes())
        require(pin["schema"] == 1, "unsupported diagram packaging descriptor")
        result = package(args, pin) if args.command == "stage" else verify(args.candidate, pin)
        if args.command == "verify" and args.require_complete:
            pending = result["pending"]
            require(not pending, f"diagram distribution reviews pending: {', '.join(pending)}")
    except (OSError, ValueError, KeyError, tarfile.TarError) as error:
        print(f"diagram packaging: {error}", file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
