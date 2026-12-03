#!/usr/bin/env python3
"""Verify the pinned PDF.js fonts against the corresponding Liberation source."""

import argparse
import io
import json
from pathlib import Path
import re
import sys
import tarfile
import zipfile

import fontTools
from fontTools.pens.basePen import BasePen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont, TTLibError


sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "assets/browser/pdf"))
from stage import check, read_descriptor, sha256, source_bytes


VERSION = "1.07.4"
FONTTOOLS_VERSION = "4.62.1"
FACES = ("Regular", "Bold", "Italic", "BoldItalic")
GLYPH = re.compile(r"^StartChar: ([^\n]+)\n(.*?)^EndChar$", re.MULTILINE | re.DOTALL)
SPLINES = re.compile(r"^SplineSet\n(.*?)^EndSplineSet$", re.MULTILINE | re.DOTALL)
# These Cyrillic glyphs mix an outline with a reference and compile as simple glyphs.
FLATTENED_COMPONENTS = {"afii10147", "afii10195"}


def field(text, name):
    matches = re.findall(rf"^{re.escape(name)}: ([^\n]+)$", text, re.MULTILINE)
    check(len(matches) == 1, f"expected one SFD {name} field")
    return matches[0]


def source_metrics(glyphs):
    widths = {}
    mapping = {}
    for name, glyph in glyphs.items():
        widths[name] = int(field(glyph, "Width"))
        _, primary, _ = map(int, field(glyph, "Encoding").split())
        codepoints = [primary] if primary >= 0 else []
        for alias in re.findall(r"^AltUni2: ([^\n]+)$", glyph, re.MULTILINE):
            for record in alias.split():
                codepoint, selector, font_id = record.split(".")
                # The compiled Unicode cmap has no variation selector or CID font.
                if selector == "ffffffff" and font_id == "0":
                    codepoints.append(int(codepoint, 16))
        for codepoint in codepoints:
            check(codepoint not in mapping or mapping[codepoint] == name,
                  f"conflicting SFD mapping for U+{codepoint:04X}")
            mapping[codepoint] = name
    return widths, mapping


class OutlinePen(BasePen):
    def __init__(self):
        super().__init__(None)
        self.contours = []
        self.components = []

    def _moveTo(self, point):
        self.start = self.current = point
        self.segments = []

    def _lineTo(self, point):
        self.segments.append((self.current, point))
        self.current = point

    def _qCurveToOne(self, control, point):
        self.segments.append((self.current, control, point))
        self.current = point

    def _closePath(self):
        if self.current != self.start:
            self._lineTo(self.start)
        if self.segments:
            # Preserve contour direction and segment order while ignoring its start point.
            pivot = min(range(len(self.segments)), key=self.segments.__getitem__)
            self.contours.append(tuple(self.segments[pivot:] + self.segments[:pivot]))

    def addComponent(self, glyphName, transformation):
        self.components.append((glyphName, tuple(transformation)))


def draw_source(glyph, names, pen, inline_components=None):
    splines = SPLINES.search(glyph)
    if splines:
        contour_open = False
        for line in splines[1].splitlines():
            *coordinates, command, _flags = line.split()
            values = list(map(float, coordinates))
            points = list(zip(values[::2], values[1::2], strict=True))
            if command == "m":
                if contour_open:
                    pen.closePath()
                pen.moveTo(*points)
                contour_open = True
            elif command == "l":
                pen.lineTo(*points)
            else:
                check(command == "c" and len(points) == 3 and points[0] == points[1],
                      f"expected a quadratic SFD segment: {line}")
                pen.qCurveTo(points[0], points[2])
        pen.closePath()

    for reference in re.findall(r"^Refer: (.*)$", glyph, re.MULTILINE):
        index, _unicode, _selection, *transform, _flags = reference.split()
        component = names[int(index)]
        transform = tuple(map(float, transform))
        if inline_components is None:
            pen.addComponent(component, transform)
        else:
            draw_source(inline_components[component], names, TransformPen(pen, transform), inline_components)


def compare_outlines(style, glyphs, font):
    names = {int(field(glyph, "Encoding").split()[2]): name for name, glyph in glyphs.items()}
    glyf = font["glyf"]
    rounded = {}
    for name in font.getGlyphOrder():
        source = OutlinePen()
        compiled = OutlinePen()
        inline = glyphs if name in FLATTENED_COMPONENTS else None
        draw_source(glyphs[name], names, source, inline)
        glyf[name].draw(compiled, glyf)
        label = f"{style}: {name}"
        check(source.components == compiled.components, f"{label} composite placement differs")
        check(len(source.contours) == len(compiled.contours), f"{label} contour count differs")
        max_delta = 0
        for expected, observed in zip(sorted(source.contours), sorted(compiled.contours)):
            check(len(expected) == len(observed), f"{label} segment count differs")
            for expected_segment, observed_segment in zip(expected, observed):
                check(len(expected_segment) == len(observed_segment), f"{label} segment type differs")
                for (source_x, source_y), (ttf_x, ttf_y) in zip(expected_segment, observed_segment):
                    max_delta = max(max_delta, abs(source_x - ttf_x), abs(source_y - ttf_y))
        # The compiled font rounds fractional source coordinates to the TrueType grid.
        check(max_delta <= 0.5, f"{label} outline coordinates differ by {max_delta:g} design units")
        if max_delta:
            rounded[name] = round(max_delta, 4)
    return {
        "compared_glyph_outlines": len(font.getGlyphOrder()),
        "flattened_source_composites": sorted(FLATTENED_COMPONENTS),
        "outline_coordinate_rounding": rounded,
    }


def compare_face(style, sfd_data, ttf_data):
    text = sfd_data.decode()
    records = GLYPH.findall(text)
    glyphs = dict(records)
    total = int(field(text, "BeginChars").split()[1])
    check(len(records) == len(glyphs) == total, f"expected {total} unique SFD glyphs")
    widths, mapping = source_metrics(glyphs)
    with TTFont(io.BytesIO(ttf_data)) as font:
        for name_id, key in [(0, "Copyright"), (1, "FamilyName"), (4, "FullName"), (6, "FontName")]:
            check(font["name"].getDebugName(name_id) == field(text, key), f"{style}: {key} differs")
        check(field(text, "Version") == VERSION and font["name"].getDebugName(5) == f"Version {VERSION}",
              f"{style}: version differs")
        check(font["head"].unitsPerEm == int(field(text, "Ascent")) + int(field(text, "Descent")),
              f"{style}: design grid differs")
        compiled_widths = {name: advance for name, (advance, _) in font["hmtx"].metrics.items()}
        compiled_mapping = font.getBestCmap()
        outline_report = compare_outlines(style, glyphs, font)

    source_only = set(widths) - set(compiled_widths)
    # FontForge source contains Cyrillic .alt1 variants omitted from the compiled faces.
    base_alt = "afiii10066.alt1" if style == "Italic" else "afii10066.alt1"
    expected_source_only = {base_alt}
    if style in {"Italic", "BoldItalic"}:
        expected_source_only.update(f"afii{number}.alt1" for number in (10068, 10069, 10081, 10084, 10090))
    check(source_only == expected_source_only, f"{style}: unexpected source-only glyphs")
    check(compiled_widths == {name: width for name, width in widths.items() if name not in source_only},
          f"{style}: advance widths differ")
    check(compiled_mapping == {codepoint: name for codepoint, name in mapping.items() if name not in source_only},
          f"{style}: Unicode mappings differ")
    return {
        "compiled_ttf_sha256": sha256(ttf_data),
        "source_sfd_sha256": sha256(sfd_data),
        "matched_advance_widths": len(compiled_widths),
        "matched_unicode_mappings": len(compiled_mapping),
        "source_only_alternates": sorted(source_only),
        **outline_report,
    }


def assess(distribution, font_source):
    check(fontTools.__version__ == FONTTOOLS_VERSION, "expected the pinned FontTools fixture version")
    pin = read_descriptor()
    inputs = source_bytes(distribution, pin["distribution"])
    sources = source_bytes(font_source, pin["font_source"])
    faces = {}
    with zipfile.ZipFile(io.BytesIO(inputs)) as release, tarfile.open(fileobj=io.BytesIO(sources), mode="r:gz") as source:
        for style in FACES:
            stem = f"LiberationSans-{style}"
            with source.extractfile(f"liberation-fonts-{VERSION}/src/{stem}.sfd") as sfd:
                faces[style] = compare_face(style, sfd.read(), release.read(f"web/standard_fonts/{stem}.ttf"))
    return {
        "distribution": pin["distribution"],
        "font_source": pin["font_source"],
        "fonttools_version": FONTTOOLS_VERSION,
        "faces": faces,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("distribution", type=Path)
    parser.add_argument("font_source", type=Path)
    args = parser.parse_args()
    try:
        result = assess(args.distribution, args.font_source)
    except (OSError, ValueError, KeyError, TTLibError, tarfile.TarError, zipfile.BadZipFile) as error:
        print(f"Liberation PDF font lineage: {error}", file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
