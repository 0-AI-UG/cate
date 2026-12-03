#!/usr/bin/env python3
"""Stage exact offline diagram candidates for the private browser host."""

import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import tarfile
import tempfile


HERE = Path(__file__).resolve().parent
TARGET = HERE.parents[2] / "target"
PACKAGE_SOURCE = re.compile(
    r"/node_modules/\.pnpm/([^/]+)/node_modules/((?:@[^/]+/)?[^/]+)"
)
MAX_ARCHIVE_BYTES = 32 * 1024 * 1024


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def pinned_members(archive, pin, members):
    expected_size = pin.get("bytes")
    limit = expected_size if expected_size is not None else MAX_ARCHIVE_BYTES
    with archive.open("rb") as source:
        data = source.read(limit + 1)
    if (
        len(data) > limit
        or (expected_size is not None and len(data) != expected_size)
        or sha256(data) != pin["sha256"]
    ):
        raise ValueError(f"{archive.name} archive differs from the pin")
    verified = {}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as source:
        for name, digest in members.items():
            member = source.getmember(f"package/{name}")
            if not member.isfile():
                raise ValueError(f"expected the regular archive member {name}")
            contents = source.extractfile(member).read()
            if sha256(contents) != digest:
                raise ValueError(f"{archive.name} member {name} differs from the pin")
            verified[name] = contents
    return verified


def mermaid_source_packages(data, pin):
    sources = json.loads(data)["sources"]
    if len(sources) != pin["source_count"]:
        raise ValueError("Mermaid source map changed")
    packages = set()
    for source in sources:
        match = PACKAGE_SOURCE.search(source)
        if match is None:
            if "node_modules" in source:
                raise ValueError(f"unrecognized package source: {source}")
            continue
        slot, name = match.groups()
        prefix = name.replace("/", "+") + "@"
        if not slot.startswith(prefix):
            raise ValueError(f"invalid pnpm source slot: {source}")
        version = re.split(r"[_()]", slot[len(prefix):], maxsplit=1)[0]
        packages.add((name, version))
    if len(packages) != pin["package_version_count"]:
        raise ValueError("Mermaid package inventory changed")
    return sorted(packages)


def stage_resources(mermaid_archive, mathjax_archive, stix_archive, output, *, source_map=False):
    mermaid = json.loads((HERE / "mermaid.json").read_bytes())
    mathjax = json.loads((HERE / "mathjax.json").read_bytes())
    notice = mathjax["stix_notice"]
    notice_bytes = (HERE / notice["file"]).read_bytes()
    if sha256(notice_bytes) != notice["sha256"]:
        raise ValueError("STIX notice differs from the pin")
    members = mermaid["members"]
    if not source_map:
        members = {name: digest for name, digest in members.items() if not name.endswith(".map")}
    data = pinned_members(mermaid_archive, mermaid["archive"], members)
    for name, contents in data.items():
        if not name.endswith(".map"):
            path = output / "mermaid" / Path(name).name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(contents)
    for name, archive in [("mathjax", mathjax_archive), ("font", stix_archive)]:
        pin = mathjax["inputs"][name]
        for member, contents in pinned_members(archive, pin, pin["members"]).items():
            path = output / name / member
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(contents)
    (output / "font" / notice["file"]).write_bytes(notice_bytes)
    return mermaid, mathjax, data.get("dist/mermaid.min.js.map")


def output_path(path):
    TARGET.mkdir(exist_ok=True)
    parent = path.parent.resolve(strict=True)
    if TARGET.resolve(strict=True) != TARGET or not parent.is_relative_to(TARGET):
        raise ValueError("diagram output must be under target")
    return parent / path.name


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mermaid", type=Path)
    parser.add_argument("mathjax", type=Path)
    parser.add_argument("stix", type=Path)
    parser.add_argument("--output", type=Path, required=True, help="new directory under target")
    args = parser.parse_args()
    output = output_path(args.output)
    with tempfile.TemporaryDirectory(prefix="diagram-stage-", dir=output.parent) as work:
        scratch = Path(work) / "resources"
        stage_resources(args.mermaid, args.mathjax, args.stix, scratch)
        output.mkdir()
        try:
            scratch.rename(output / "resources")
        except OSError:
            output.rmdir()
            raise
    print(output)


if __name__ == "__main__":
    main()
