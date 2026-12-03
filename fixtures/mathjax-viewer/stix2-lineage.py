#!/usr/bin/env python3
"""Compare pinned MathJax STIX2 browser glyphs with official STIX OTF releases."""

import argparse
import base64
import hashlib
import io
import json
from pathlib import Path
import re
import sys
import tarfile
import zipfile
from decimal import Decimal

import fontTools
from fontTools.pens.recordingPen import DecomposingRecordingPen, RecordingPen
from fontTools.svgLib.path import parse_path
from fontTools.ttLib import TTFont


ASSETS = Path(__file__).resolve().parents[2] / "assets/browser/diagrams"
DEFINITION = "def/mathjax-stix2.ts"
VARIANTS = {
    "normal": ("STIXTwoMath-Regular.otf", 731),
    "bold": ("STIXTwoText-Bold.otf", 74),
    "italic": ("STIXTwoText-Italic.otf", 42),
    "bold-italic": ("STIXTwoText-BoldItalic.otf", 43),
    "tex-oldstyle": ("STIXTwoText-Regular.otf", 10),
}
SVG_ENTRY = re.compile(r"\b(0x[\da-fA-F]+): \[[-.\d]+, [-.\d]+, ([-.\d]+), \{ p: '([^']+)'")
DYNAMIC_FACES = {
    "normal": ("STX-M", 3238),
    "bold": ("STX-B", 965),
    "italic": ("STX-I", 967),
    "bold-italic": ("STX-BI", 967),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def read_pinned(path, pin):
    with path.open("rb") as source:
        data = source.read(pin["bytes"] + 1)
    require(len(data) == pin["bytes"] and sha256(data) == pin["sha256"], f"{path.name} differs from its pin")
    return data


def contours(operations):
    """Normalize implicit closure and zero-length lines in filled glyph outlines."""
    result = []
    start = None
    for operation, points in operations:
        if operation == "moveTo":
            start = points
        if operation == "lineTo" and points[0] == result[-1][1][-1]:
            continue
        if operation in {"closePath", "endPath"}:
            if result[-1] == ("lineTo", start):
                result.pop()
            operation = "closePath"
        result.append((operation, points))
    return result


def glyph_outline(glyph_set, name):
    pen = DecomposingRecordingPen(glyph_set)
    glyph_set[name].draw(pen)
    return contours(pen.value)


def svg_outline(path):
    pen = RecordingPen()
    parse_path("M" + path, pen)
    return contours(pen.value)


def compare_face(font, samples, variant):
    cmap = font.getBestCmap()
    glyph_set = font.getGlyphSet()
    require(font["head"].unitsPerEm == 1000, "expected a 1000-unit STIX design grid")
    width_differences = {}
    for character, width, expected in samples:
        name = cmap[int(character, 16)]
        if variant == "tex-oldstyle":
            name += ".OT"
        require(glyph_outline(glyph_set, name) == expected, f"{variant} {character}: outline differs")
        advance = font["hmtx"].metrics[name][0]
        if advance != width:
            width_differences[character] = {"otf": advance, "mathjax": width}
    return width_differences


def stylistic_set_one(font):
    table = font["GSUB"].table
    lookups = {
        index
        for record in table.FeatureList.FeatureRecord
        if record.FeatureTag == "ss01"
        for index in record.Feature.LookupListIndex
    }
    require(len(lookups) == 1, "expected one STIX math stylistic set lookup")
    lookup = table.LookupList.Lookup[lookups.pop()]
    require(lookup.LookupType == 1 and len(lookup.SubTable) == 1,
            "expected a single STIX math glyph substitution")
    return lookup.SubTable[0].mapping


def compare_dynamic_face(font, records, variant):
    cmap = font.getBestCmap()
    glyph_set = font.getGlyphSet()
    require(0x344 not in cmap, "expected U+0344 to use the definition's named glyph")
    cmap = {**cmap, 0x344: "dieresistonoscomb"}
    substitutions = {}
    if variant == "normal":
        require(0xE250 not in cmap, "expected U+E250 to use the definition's named glyph")
        cmap[0xE250] = "S_S"
        substitutions = stylistic_set_one(font)
    differences = set()
    for (module, codepoint), expected in records.items():
        name = cmap[codepoint]
        if variant == "normal" and module == "svg/dynamic/script.js":
            name = substitutions.get(name, name)
        if glyph_outline(glyph_set, name) != expected:
            differences.add((module, codepoint))
    return differences


def brace_connectors(font):
    variants = font["MATH"].table.MathVariants
    index = variants.VertGlyphCoverage.glyphs.index("braceleft")
    parts = variants.VertGlyphConstruction[index].GlyphAssembly.PartRecords
    top = next(part for part in parts if part.glyph == "uni23A7")
    return [top.StartConnectorLength, top.EndConnectorLength]


def inspect_dynamic_face(member, browser, variant, count):
    name = re.escape(variant)
    readable_variant = re.compile(rf"^    '{name}': \{{(?:\n(.*?)^    )?\}},?$", re.MULTILINE | re.DOTALL)
    staged_name = f'"{name}"' if "-" in name else name
    staged_variant = re.compile(rf'(?:[{{,]){staged_name}:\{{(.*?)(?=\}},(?:\w+|"[\w-]+"):\{{|\}}\}}\))')
    records = {}
    for module, script in browser.items():
        if not module.startswith("svg/dynamic/"):
            continue
        readable = readable_variant.search(member("mjs/" + module).decode())
        staged = staged_variant.search(script.decode())
        require(bool(readable) == bool(staged), f"{module}: {variant} variant differs")
        if readable is None:
            continue
        # The readable and staged files use the same paths with different property syntax.
        source_rows = [
            (int(character, 16), path)
            for character, path in re.findall(
                r"^        (0x[\dA-F]+): \[[^\n]+?\bp: '([^']+)'", readable[1] or "", re.MULTILINE
            )
        ]
        staged_rows = [
            (int(Decimal(character)), path)
            for character, path in re.findall(r'(?:^|,)(\d+(?:e\d+)?):\[[^\]]*?\bp:"([^"]+)"', staged[1])
        ]
        require(source_rows == staged_rows, f"{module}: staged {variant} outline records differ")
        require(len(dict(source_rows)) == len(source_rows), f"{module}: duplicate {variant} outline records")
        records.update({(module, codepoint): svg_outline(path) for codepoint, path in staged_rows})
    require(len(records) == count, f"unexpected staged dynamic {variant} outline count")
    return records


def inspect_bundle(data, font_pin, pin):
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as bundle:
        def member(name):
            entry = bundle.getmember("package/" + name)
            require(entry.isfile(), f"expected a regular package member {name}")
            return bundle.extractfile(entry).read()

        definition = member(DEFINITION)
        require(sha256(definition) == pin["definition_sha256"], "published font definition differs")
        names = set(re.findall(rb"\./fonts/([\w-]+\.otf)", definition))
        require(names == {name.encode() for name, _ in VARIANTS.values()}, "published OTF names differ")
        require(b"@mathjax/font-tools/js/SVGFont.js" in definition, "font generator import differs")
        require(b"readMathTable: true" in definition, "font definition no longer reads the MATH table")
        definition_text = definition.decode()
        for variant, (font, _) in DYNAMIC_FACES.items():
            filename, _ = VARIANTS[variant]
            require(re.search(rf"'{font}':\s+\[\s*'\./fonts/{re.escape(filename)}'", definition_text)
                    and f"StixVariant('{variant}', '{font}'" in definition_text,
                    f"expected the {variant} SVG variant to use {filename}")
        require(b"['dieresistonoscomb', 0x344]" in definition, "expected the named U+0344 glyph")
        require(b"['S_S', 0xE250]" in definition, "expected the named U+E250 glyph")
        require(b"CHARSET.MathScript.feature('ss01')" in definition
                and b"CHARSET.MathBoldScript.feature('ss01')" in definition,
                "expected stylistic set one for the normal script glyphs")
        require(not any(entry.name.lower().endswith((".otf", ".ttf", ".sfd")) for entry in bundle),
                "expected the font package to omit the original OTF inputs")
        browser = {}
        for name, digest in font_pin["members"].items():
            browser[name] = member(name)
            require(sha256(browser[name]) == digest, f"browser glyph module differs: {name}")
        samples = {}
        for variant, (_, count) in VARIANTS.items():
            path = f"mjs/svg/{variant}.js"
            source_map = json.loads(member(path + ".map"))
            require(source_map["sources"] == [f"../../ts/svg/{variant}.ts"] and "sourcesContent" not in source_map,
                    f"{variant}: expected a source map without source text")
            samples[variant] = []
            for character, width, path_data in SVG_ENTRY.findall(member(path).decode()):
                require(any(path_data.encode() in script for script in browser.values()),
                        f"{variant} {character}: sampled path absent from the staged SVG modules")
                samples[variant].append((character, int(Decimal(width) * 1000), svg_outline(path_data)))
            require(len(samples[variant]) == count, f"{variant}: expected {count} browser glyphs")

        dynamic_faces = {
            variant: inspect_dynamic_face(member, browser, variant, count)
            for variant, (_, count) in DYNAMIC_FACES.items()
        }

        delimiters = member("mjs/svg/delimiters.js").decode()
        brace = re.search(r"0x7B: \{\s*(.*?)\n    },", delimiters, re.DOTALL)[1]
        fields = re.findall(r"^\s*(\w+):", brace, re.MULTILINE)
        require(fields == ["dir", "sizes", "stretch", "HDW"], "emitted SVG brace fields differ")
        require("stretch: [0x23A7, 0x23AA, 0x23A9, 0x23A8]" in brace, "emitted brace parts differ")
    return samples, fields, dynamic_faces


def assess(font_archive, metadata, upstream):
    pin = json.loads((ASSETS / "stix2-lineage.json").read_bytes())
    font_pin = json.loads((ASSETS / "mathjax.json").read_bytes())["inputs"]["font"]
    require(pin["schema"] == 1 and fontTools.__version__ == pin["fonttools_version"], "expected the pinned FontTools fixture version")
    published = json.loads(metadata.read_bytes())
    require(
        published["name"] == font_pin["package"] and published["version"] == font_pin["version"]
        and published["repository"]["url"] == pin["repository"]
        and published["gitHead"] == pin["git_head"]
        and published["dist"]["tarball"] == font_pin["source"]
        and published["dist"]["integrity"] == pin["archive_integrity"],
        "npm release metadata differs from the pin",
    )
    data = read_pinned(font_archive, font_pin)
    integrity = "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode()
    require(integrity == pin["archive_integrity"], "npm archive integrity differs")
    samples, brace_fields, dynamic_faces = inspect_bundle(data, font_pin, pin)
    candidates = {}
    dynamic_differences = {variant: {} for variant in dynamic_faces}
    for version, release in pin["stix_releases"].items():
        archive = read_pinned(upstream / f"stix-{version}.zip", release)
        faces = {}
        with zipfile.ZipFile(io.BytesIO(archive)) as source:
            for variant, (filename, count) in VARIANTS.items():
                data = source.read("static_otf/" + filename)
                with TTFont(io.BytesIO(data)) as font:
                    faces[filename] = {
                        "sha256": sha256(data),
                        "font_version": font["name"].getDebugName(5),
                        "outlines_matched": count,
                        "advance_width_differences": compare_face(font, samples[variant], variant),
                    }
                    if variant == "normal":
                        faces[filename]["brace_top_connectors"] = brace_connectors(font)
                    if variant in dynamic_faces:
                        dynamic_differences[variant][version] = compare_dynamic_face(font, dynamic_faces[variant], variant)
        candidates[version] = {"archive": release, "otf_files": faces}
    dynamic_report = {}
    for variant, records in dynamic_faces.items():
        by_release = dynamic_differences[variant]
        dynamic_report[variant] = {
            "compared_outlines": len(records),
            "matching_outlines": {
                version: len(records) - len(differences) for version, differences in by_release.items()
            },
            "outline_witnesses": [
                {
                    "codepoint": f"U+{codepoint:04X}",
                    "staged_module": module,
                    "matching_releases": [
                        version for version, differences in by_release.items() if (module, codepoint) not in differences
                    ],
                }
                for module, codepoint in sorted(set.union(*by_release.values()))
            ],
        }
    return {
        "fonttools_version": pin["fonttools_version"],
        "mathjax_git_head": pin["git_head"],
        "mathjax_otf_definition_sha256": pin["definition_sha256"],
        "matched_outlines_per_release": sum(len(rows) for rows in samples.values()),
        "mathjax_svg_brace_fields": brace_fields,
        "matching_stix_releases": candidates,
        "dynamic_face_outlines": dynamic_report,
        "exact_inputs_and_generator_unverified": True,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("font_archive", type=Path)
    parser.add_argument("registry_metadata", type=Path)
    parser.add_argument("stix_archives", type=Path)
    args = parser.parse_args()
    try:
        result = assess(args.font_archive, args.registry_metadata, args.stix_archives)
    except (OSError, ValueError, KeyError, tarfile.TarError, zipfile.BadZipFile) as error:
        print(f"STIX2 lineage: {error}", file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
