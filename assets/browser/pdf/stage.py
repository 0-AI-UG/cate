#!/usr/bin/env python3
"""Stage the pinned PDF.js renderer for desktop packaging."""

import argparse
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import re
import tarfile
import tempfile
from urllib.parse import quote
import zipfile


HERE = Path(__file__).resolve().parent
TARGET = HERE.parents[2] / "target"
PAYLOAD = "assets/browser/pdf"
MANIFEST = "assets/manifest.json"
MPL_NOTICE = "MPL-2.0.txt"
MPL_SHA256 = "3f3d9e0024b1921b067d6f7f88deb4a60cbe7a78e76c64e3f1d7fc3b779b9d04"
FONT_SOURCE_ROOT = "liberation-fonts-1.07.4"
FONT_SOURCE_ARCHIVE = f"font-source/{FONT_SOURCE_ROOT}.tar.gz"
FONT_DEBIAN_ARCHIVE = "font-source/fonts-liberation_1.07.4-11.debian.tar.xz"
FONT_DEBIAN_NOTICE = "font-source/DEBIAN-COPYRIGHT"
FONT_LICENSE = "GPL-2.0-only WITH LicenseRef-Liberation-font-exception"
MODULES = {
    "LICENSE",
    "build/pdf.mjs",
    "build/pdf.renderer.mjs",
    "build/pdf.worker.mjs",
    "web/viewer.css",
    "web/viewer.html",
    "web/viewer.mjs",
}
RESOURCE_DIRS = {"cmaps", "iccs", "images", "locale", "standard_fonts", "wasm"}
SCRIPTING_ASSETS = {"LICENSE_PDFJS_QUICKJS", "LICENSE_QUICKJS", "quickjs-eval.js", "quickjs-eval.wasm"}
DECODERS = {
    "jbig2": "Apache-2.0 AND BSD-3-Clause",
    "openjpeg": "BSD-2-Clause",
    "qcms": "MIT",
}


def check(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(payload):
    return hashlib.sha256(payload).hexdigest()


def source_bytes(path, pin):
    with path.open("rb") as source:
        data = source.read(pin["bytes"] + 1)
    check(len(data) == pin["bytes"] and sha256(data) == pin["sha256"], f"{pin['url']} input digest mismatch")
    return data


def render_inputs(path):
    if path.as_posix() in MODULES:
        return True
    return (
        len(path.parts) > 2
        and path.parts[:1] == ("web",)
        and path.parts[1] in RESOURCE_DIRS
        and path.name not in SCRIPTING_ASSETS
    )


def set_option(text, name, old, new):
    original = f'["{name}", {{\n  value: {old},'
    check(text.count(original) == 1, f"PDF.js changed the {name} option")
    return text.replace(original, f'["{name}", {{\n  value: {new},')


def style_toolbar(css):
    start, end = "#toolbarSidebar {\n", "#toolbarContainer {\n"
    check(css.count(start) == css.count(end) == 1, "PDF.js changed the toolbar CSS boundaries")
    before, _, css = css.partition(start)
    toolbar, _, after = css.partition(end)

    # The pinned Servo build does not paint CSS masks. Reuse the bundled SVGs.
    toolbar, count = re.subn(
        r"(?m)^([ ]+)-webkit-mask-image: var\((--(?:toolbarButton|secondaryToolbarButton|findbarButton)-[A-Za-z]+-icon)\);\n"
        r"\1        mask-image: var\(\2\);$",
        r"\1background-image: var(\2);",
        toolbar,
    )
    check(count == 43, "PDF.js changed the toolbar icon masks")

    for original, replacement in [
        (
            "    background-color: var(--toolbar-icon-bg-color);\n"
            "    -webkit-mask-size: cover;\n"
            "            mask-size: cover;\n"
            "    -webkit-mask-position: center;\n"
            "            mask-position: center;",
            "    background-size: contain;\n"
            "    background-position: center;\n"
            "    background-repeat: no-repeat;",
        ),
        (
            "    background-color: var(--toolbar-icon-bg-color);\n"
            "    -webkit-mask-size: cover;\n"
            "            mask-size: cover;\n\n"
            "    inset-inline-end: 4px;",
            "    background-size: contain;\n"
            "    background-position: center;\n"
            "    background-repeat: no-repeat;\n\n"
            "    inset-inline-end: 4px;",
        ),
        ("\n    &::before {\n      background-color: var(--toggled-btn-color);\n    }\n", ""),
        ("\n    &::before {\n      background-color: var(--toolbar-icon-hover-bg-color);\n    }\n", ""),
        (
            "\n  &:is(:hover, :focus-visible, :active)::after {\n"
            "    background-color: var(--toolbar-icon-hover-bg-color);\n"
            "  }\n",
            "",
        ),
    ]:
        check(toolbar.count(original) == 1, "PDF.js changed the toolbar icon styling")
        toolbar = toolbar.replace(original, replacement)

    return before + start + toolbar + end + after + """
/* Modified by Cate to paint the PDF.js toolbar icons in Servo. */
@media (prefers-color-scheme: dark) {
  .toolbarButton::before,
  .dropdownToolbarButton::after {
    filter: invert(1);
  }
}
"""


def render_payload(distribution, font_source, font_debian_source, output):
    output.mkdir(parents=True)
    with zipfile.ZipFile(io.BytesIO(distribution)) as archive:
        names = set()
        for member in archive.infolist():
            path = PurePosixPath(member.filename)
            if member.is_dir() or not render_inputs(path):
                continue
            check(not path.is_absolute() and ".." not in path.parts and "\\" not in member.filename, f"unsafe path {path}")
            check(path not in names, f"duplicate {path}")
            names.add(path)
            target = output / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(archive.read(member))

    with tarfile.open(fileobj=io.BytesIO(font_source), mode="r:gz") as archive:
        sources = set(archive.getnames())
        for font in (output / "web/standard_fonts").glob("*.ttf"):
            check(f"{FONT_SOURCE_ROOT}/src/{font.stem}.sfd" in sources, f"missing corresponding source for {font.name}")
        for entry in ["COPYING", "License.txt", "Makefile", "scripts/fontexport.pe"]:
            check(f"{FONT_SOURCE_ROOT}/{entry}" in sources, f"missing font archive entry {entry}")
    with tarfile.open(fileobj=io.BytesIO(font_debian_source), mode="r:xz") as archive:
        for entry in ["debian/copyright", "debian/patches/series", "debian/rules"]:
            check(archive.getmember(entry).isfile(), f"invalid Debian font source entry {entry}")
        with archive.extractfile("debian/copyright") as notice:
            debian_notice = notice.read()
    (output / "font-source").mkdir()
    (output / FONT_SOURCE_ARCHIVE).write_bytes(font_source)
    (output / FONT_DEBIAN_ARCHIVE).write_bytes(font_debian_source)
    (output / FONT_DEBIAN_NOTICE).write_bytes(debian_notice)

    viewer = output / "web/viewer.mjs"
    text = viewer.read_text(encoding="utf-8")
    for name, old, new in [
        ("defaultUrl", '"compressed.tracemonkey-pldi-09.pdf"', '""'),
        ("enableScripting", "true", "false"),
        ("disablePreferences", "false", "true"),
        ("annotationMode", "2", "1"),
        ("annotationEditorMode", "0", "-1"),
        ("enableXfa", "true", "false"),
        ("enableGuessAltText", "true", "false"),
        ("enableAltTextModelDownload", "true", "false"),
    ]:
        text = set_option(text, name, old, new)
    viewer.write_bytes(("// Modified by Cate to configure read-only viewing and disable PDF scripting.\n" + text).encode())

    stylesheet = output / "web/viewer.css"
    stylesheet.write_bytes(style_toolbar(stylesheet.read_text(encoding="utf-8")).encode())

    paths = {p.relative_to(output).as_posix() for p in output.rglob("*") if p.is_file()}
    check(MODULES <= paths, "viewer or worker module missing")
    check(len(list((output / "web/cmaps").glob("*.bcmap"))) == 168, "unexpected CMap set")
    check(len(list((output / "web/standard_fonts").glob("*.ttf"))) == 4, "unexpected Liberation font set")
    check(len(list((output / "web/standard_fonts").glob("*.pfb"))) == 10, "unexpected Foxit font set")
    for directory in ["cmaps", "iccs", "standard_fonts", "wasm"]:
        check(any(path.startswith(f"web/{directory}/LICENSE") for path in paths), f"{directory} notice missing")
    for image in re.findall(r"url\((images/[^)]+)\)", (output / "web/viewer.css").read_text()):
        check(f"web/{image}" in paths, f"missing viewer CSS asset {image}")
    for locale in json.loads((output / "web/locale/locale.json").read_bytes()).values():
        check(f"web/locale/{locale.removeprefix('./')}" in paths, f"missing locale {locale}")
    return sorted(paths)


def license_for(path, data, notices):
    if path.startswith("web/cmaps/"):
        return "BSD-3-Clause", f"{PAYLOAD}/web/cmaps/LICENSE"
    if path.startswith("web/iccs/"):
        return "CC0-1.0", f"{PAYLOAD}/web/iccs/LICENSE"
    if path in {FONT_DEBIAN_ARCHIVE, FONT_DEBIAN_NOTICE}:
        return FONT_LICENSE, f"{PAYLOAD}/{FONT_DEBIAN_NOTICE}"
    if path.endswith((".ttf", "/LICENSE_LIBERATION")) or path == FONT_SOURCE_ARCHIVE:
        return FONT_LICENSE, f"{PAYLOAD}/web/standard_fonts/LICENSE_LIBERATION"
    if path.endswith((".pfb", "/LICENSE_FOXIT")):
        return "BSD-3-Clause", f"{PAYLOAD}/web/standard_fonts/LICENSE_FOXIT"
    if path.startswith("web/wasm/"):
        name = PurePosixPath(path).name.lower()
        decoder = next((prefix for prefix in DECODERS if prefix in name), None)
        check(decoder is not None, f"unclassified decoder asset {path}")
        return DECODERS[decoder], f"{notices}/{decoder}.txt"
    if b"This Source Code Form is subject to the terms of the Mozilla Public" in data[:500]:
        return "MPL-2.0", f"{notices}/{MPL_NOTICE}"
    return "Apache-2.0", f"{PAYLOAD}/LICENSE"


def release_assets(distribution, font_source, font_debian_source, output, descriptor):
    payload = output / PAYLOAD
    paths = render_payload(distribution, font_source, font_debian_source, payload)
    notices = f"assets/licenses/pdfjs-{descriptor['version']}"
    notice_root = output / notices
    notice_root.mkdir(parents=True)

    mpl = (HERE / MPL_NOTICE).read_bytes()
    check(sha256(mpl) == MPL_SHA256, "Mozilla Public License notice digest mismatch")
    (notice_root / MPL_NOTICE).write_bytes(mpl)
    for decoder in DECODERS:
        paths_to_notices = [f"web/wasm/LICENSE_{name}{decoder.upper()}" for name in ("", "PDFJS_")]
        text = b"\n\n".join(
            path.encode() + b"\n\n" + (payload / path).read_bytes()
            for path in paths_to_notices
        )
        (notice_root / f"{decoder}.txt").write_bytes(text)

    assets = []
    tree = {}
    for path in paths:
        relative = f"{PAYLOAD}/{path}"
        data = (output / relative).read_bytes()
        license, license_file = license_for(path, data, notices)
        if path == FONT_SOURCE_ARCHIVE:
            source = descriptor["font_source"]["url"]
        elif path == FONT_DEBIAN_ARCHIVE:
            source = descriptor["font_debian_source"]["url"]
        elif path == FONT_DEBIAN_NOTICE:
            source = descriptor["font_debian_source"]["url"] + "#debian/copyright"
        else:
            source = descriptor["distribution"]["url"] + "#" + quote(path)
        digest = sha256(data)
        license_digest = sha256((output / license_file).read_bytes())
        tree[relative] = digest
        tree[license_file] = license_digest
        assets.append({
            "path": relative,
            "sha256": digest,
            "source": source,
            "license": license,
            "license_file": license_file,
            "license_sha256": license_digest,
        })

    overlay = (json.dumps({"schema": 2, "assets": assets, "pending": []}, indent=2) + "\n").encode()
    (output / MANIFEST).write_bytes(overlay)
    return {
        "asset_count": len(assets),
        "asset_tree_sha256": sha256(json.dumps(tree, sort_keys=True).encode()),
        "overlay_sha256": sha256(overlay),
    }


def read_descriptor():
    descriptor = json.loads((HERE / "bundle.json").read_bytes())
    check(descriptor["schema"] == 1, "unsupported PDF.js bundle descriptor")
    return descriptor


def stage(archive, font_source, font_debian_source, output):
    descriptor = read_descriptor()
    report = release_assets(
        source_bytes(archive, descriptor["distribution"]),
        source_bytes(font_source, descriptor["font_source"]),
        source_bytes(font_debian_source, descriptor["font_debian_source"]),
        output,
        descriptor,
    )
    for field, value in report.items():
        check(value == descriptor[field], f"PDF.js {field} differs from the release pin")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="the pinned PDF.js distribution ZIP")
    parser.add_argument("font_source", type=Path, help="the original Liberation source archive")
    parser.add_argument("font_debian_source", type=Path, help="the corresponding Debian Liberation source packaging archive")
    parser.add_argument("--output", required=True, type=Path, help="a new output directory under target")
    args = parser.parse_args()
    TARGET.mkdir(exist_ok=True)
    parent = args.output.parent.resolve(strict=True)
    check(TARGET.resolve(strict=True) == TARGET and parent.is_relative_to(TARGET), "PDF.js output must be under target")
    output = parent / args.output.name
    with tempfile.TemporaryDirectory(prefix="pdfjs-stage-", dir=parent) as temporary:
        scratch = Path(temporary)
        report = stage(args.archive, args.font_source, args.font_debian_source, scratch)
        output.mkdir()
        try:
            (scratch / "assets").rename(output / "assets")
        except OSError:
            output.rmdir()
            raise
    print(json.dumps(report, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()


