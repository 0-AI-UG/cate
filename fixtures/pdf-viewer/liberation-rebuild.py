#!/usr/bin/env python3
"""Replay the Debian provenance of the PDF.js Liberation Sans fonts."""

import argparse
from datetime import UTC, datetime
import io
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tarfile
import tempfile
import zipfile

import fontTools
from fontTools.ttLib import TTFont, TTLibError

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "assets/browser/pdf"))
from stage import check, read_descriptor, sha256, source_bytes


DEBIAN_POOL = "https://deb.debian.org/debian/pool/main/f/fonts-liberation"
DEBIAN_PACKAGE = {
    "url": f"{DEBIAN_POOL}/fonts-liberation_1.07.4-11_all.deb",
    "bytes": 827812,
    "sha256": "efd381517f958b01969343634ffcbdd60056be7779af84c6f53a005090430204",
}
DEBIAN_BUILDINFO = {
    "url": "https://buildinfos.debian.net/buildinfo-pool/f/fonts-liberation/fonts-liberation_1.07.4-11_all.buildinfo",
    "sha256": "9f218eeaea238712768a907aa40ee8671bd34730d07e2f150c2d9d4fc8f8db33",
}
FACES = ("Regular", "Bold", "Italic", "BoldItalic")
FONTTOOLS_VERSION = "4.62.1"
MAC_EPOCH_SECONDS = 2082844800


def apply_debian_patches(root, archive):
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:xz") as debian:
        series = debian.extractfile("debian/patches/series").read().decode().splitlines()
        for name in series:
            patch = debian.extractfile(f"debian/patches/{name}").read()
            subprocess.run(["patch", "-s", "-f", "-F", "0", "-p1"], cwd=root, input=patch, check=True)
        return series, debian.extractfile("debian/copyright").read()


def compare_face(released, packaged, patched_source, repeat_outputs):
    check(released == packaged, "PDF.js and Debian font bytes differ")
    with TTFont(io.BytesIO(released)) as reference:
        version, generator, _created, modified = struct.unpack(">IQQQ", reference.reader["FFTM"])
        check(version == 1, "unexpected FontForge timestamp table version")
        source_times = re.findall(rb"^ModificationTime: (\d+)$", patched_source, re.MULTILINE)
        check(len(source_times) == 1 and int(source_times[0]) == modified - MAC_EPOCH_SECONDS,
              "Debian-patched SFD timestamp differs from the packaged font")
        evidence = {
            "packaged_bytes": len(packaged),
            "packaged_sha256": sha256(packaged),
            "debian_patched_sfd_sha256": sha256(patched_source),
            "packaged_fontforge_source_time": datetime.fromtimestamp(generator - MAC_EPOCH_SECONDS, UTC).isoformat(),
            "packaged_sfd_modification_time": datetime.fromtimestamp(modified - MAC_EPOCH_SECONDS, UTC).isoformat(),
        }
        if repeat_outputs:
            first, second = repeat_outputs
            check(first == second, "independent FontForge runs differ")
            with TTFont(io.BytesIO(first)) as rebuilt:
                ref_tables = set(reference.reader.keys())
                rebuilt_tables = set(rebuilt.reader.keys())
                reference_head = vars(reference["head"])
                rebuilt_head = vars(rebuilt["head"])
                evidence["candidate_rebuild"] = {
                    "bytes": len(first),
                    "sha256": sha256(first),
                    "matches_packaged_bytes": first == packaged,
                    "changed_tables": sorted(tag for tag in ref_tables & rebuilt_tables
                                             if reference.reader[tag] != rebuilt.reader[tag]),
                    "added_tables": sorted(rebuilt_tables - ref_tables),
                    "removed_tables": sorted(ref_tables - rebuilt_tables),
                    "same_cmap_records_and_mappings": [cmap_record(table) for table in reference["cmap"].tables]
                    == [cmap_record(table) for table in rebuilt["cmap"].tables],
                    "changed_head_fields": sorted(key for key in reference_head.keys() | rebuilt_head.keys()
                                                  if reference_head.get(key) != rebuilt_head.get(key)),
                }
        return evidence


def cmap_record(table):
    return table.platformID, table.platEncID, table.language, table.format, table.cmap


def assess(args):
    check(fontTools.__version__ == FONTTOOLS_VERSION, "expected the pinned FontTools fixture version")
    descriptor = read_descriptor()
    release_bytes = source_bytes(args.distribution, descriptor["distribution"])
    source = source_bytes(args.font_source, descriptor["font_source"])
    package_bytes = source_bytes(args.debian_package, DEBIAN_PACKAGE)
    patches = source_bytes(args.debian_patches, descriptor["font_debian_source"])
    buildinfo = args.debian_buildinfo.read_bytes()
    check(sha256(buildinfo) == DEBIAN_BUILDINFO["sha256"], "Debian buildinfo digest differs")
    check(f" {DEBIAN_PACKAGE['sha256']} {DEBIAN_PACKAGE['bytes']} fonts-liberation_1.07.4-11_all.deb\n"
          .encode() in buildinfo, "Debian buildinfo does not bind the font package")
    build_lines = re.findall(
        r'^Build-Architecture: .+$|^ (?:fontforge-common|fontforge-nox|libfontforge3|fonttools|python3-fonttools) '
        r'\(= [^)]+\)|^ SOURCE_DATE_EPOCH="[0-9]+"$', buildinfo.decode(), re.MULTILINE)
    if args.repeat_outputs:
        check(args.repeat_outputs[0].resolve() != args.repeat_outputs[1].resolve(),
              "independent FontForge output directories must be distinct")
    with tempfile.TemporaryDirectory(prefix="liberation-rebuild-", dir=args.work_dir) as temp:
        package_file = Path(temp) / "fonts-liberation.deb"
        package_file.write_bytes(package_bytes)
        data = subprocess.check_output(["ar", "-p", os.fspath(package_file), "data.tar.xz"])
        with tarfile.open(fileobj=io.BytesIO(source), mode="r:gz") as upstream:
            upstream.extractall(temp, filter="data")
        root = Path(temp) / "liberation-fonts-1.07.4"
        series, copyright_bytes = apply_debian_patches(root, patches)
        faces = {}
        with zipfile.ZipFile(io.BytesIO(release_bytes)) as release, \
                tarfile.open(fileobj=io.BytesIO(data), mode="r:xz") as package:
            check(package.extractfile("./usr/share/doc/fonts-liberation/copyright").read() == copyright_bytes,
                  "Debian package copyright differs from its source")
            for style in FACES:
                stem = f"LiberationSans-{style}"
                name = f"{stem}.ttf"
                try:
                    faces[style] = compare_face(
                        release.read(f"web/standard_fonts/{name}"),
                        package.extractfile(f"./usr/share/fonts/truetype/liberation/{name}").read(),
                        (root / "src" / f"{stem}.sfd").read_bytes(),
                        [(directory / name).read_bytes() for directory in args.repeat_outputs or []],
                    )
                except ValueError as error:
                    raise ValueError(f"{style}: {error}") from error
    return {
        "distribution": descriptor["distribution"],
        "font_source": descriptor["font_source"],
        "debian_package": DEBIAN_PACKAGE,
        "debian_patches": descriptor["font_debian_source"],
        "debian_patch_series": series,
        "debian_copyright_sha256": sha256(copyright_bytes),
        "debian_buildinfo": DEBIAN_BUILDINFO,
        "historical_build_inputs": [line.strip() for line in build_lines],
        "fonttools_version": FONTTOOLS_VERSION,
        "faces": faces,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for argument in ("distribution", "font_source", "debian_package", "debian_patches", "debian_buildinfo"):
        parser.add_argument(argument, type=Path)
    parser.add_argument("--work-dir", type=Path, required=True)
    parser.add_argument("--repeat-outputs", type=Path, nargs=2, metavar=("FIRST", "SECOND"))
    args = parser.parse_args()
    try:
        print(json.dumps(assess(args), indent=2, sort_keys=True))
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError,
            struct.error, TTLibError, tarfile.TarError, zipfile.BadZipFile) as error:
        print(f"Liberation PDF font rebuild: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
