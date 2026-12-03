import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";

const MIB = 1024 * 1024;
export const CMAP_BOUNDARY = 16 * MIB;
export const FONT_BOUNDARY = 20 * MIB;
export const FONT_SHA256 = "f8ace1f892b2bd9dc1792ba7f097fa7588f84fed48321480e04de5390828221f";

export async function readPinnedFont(path) {
  const bytes = await readFile(path);
  assert.equal(createHash("sha256").update(bytes).digest("hex"), FONT_SHA256);
  return bytes;
}

function coloredGlyphs(text, rgb) {
  const fill = rgb.map(channel => (channel / 255).toFixed(6)).join(" ");
  return Buffer.from(`${fill} rg\nBT /F1 220 Tf 220 TL 50 535 Td (${text}) Tj\n` +
    `T* (${text}) Tj\nT* (${text}) Tj ET\n`, "ascii");
}

export function fontPdf(font, { native = false } = {}) {
  const sections = [];
  const offsets = [];
  let position = 0;
  function append(value) {
    const bytes = typeof value === "string" ? Buffer.from(value, "ascii") : value;
    sections.push([position, bytes]);
    position += bytes.length;
  }
  function dictionary(number, body) {
    offsets[number] = position;
    append(`${number} 0 obj\n${body}\nendobj\n`);
  }
  function header(number, length, extra = "") {
    return `${number} 0 obj\n<< /Length ${length}${extra} >>\nstream\n`;
  }
  const terminator = "\nendstream\nendobj\n";
  function stream(number, body, extra = "") {
    offsets[number] = position;
    append(header(number, body.length, extra));
    append(body);
    append(terminator);
  }
  function padTo(number, nextObject) {
    const length = nextObject - position - header(number, "0000000000").length - terminator.length;
    assert.ok(length >= 0);
    offsets[number] = position;
    append(header(number, String(length).padStart(10, "0")));
    position += length;
    append(terminator);
  }

  append("%PDF-1.7\n");
  append(new Uint8Array([0x25, 0xe2, 0xe3, 0xcf, 0xd3, 0x0a]));
  dictionary(1, "<< /Type /Catalog /Pages 2 0 R >>");
  const resources = "/Resources << /Font << /F1 4 0 R >> >>";
  if (native) {
    dictionary(2, "<< /Type /Pages /Count 4 /Kids [3 0 R 12 0 R 13 0 R 14 0 R] >>");
    for (const [number, contents] of [[3, 5], [12, 15], [13, 16], [14, 17]]) {
      dictionary(number, `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 540 720] ` +
        `${resources} /Contents ${contents} 0 R >>`);
    }
  } else {
    dictionary(2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    dictionary(3, `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] ${resources} /Contents 5 0 R >>`);
  }
  dictionary(4, "<< /Type /Font /Subtype /TrueType /BaseFont /LiberationSans /FirstChar 65 /LastChar 66" +
    " /Widths [667 667] /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R /ToUnicode 8 0 R >>");
  if (native) {
    // Match the native screenshot oracle with colors painted only by glyphs.
    stream(5, coloredGlyphs("ABA", [218, 47, 105]));
    stream(15, coloredGlyphs("AAB", [96, 103, 126]));
    stream(16, coloredGlyphs("BBA", [96, 103, 126]));
  } else {
    stream(5, Buffer.from("BT /F1 24 Tf 10 90 Td <4142> Tj ET\n"));
  }
  dictionary(6, "<< /Type /FontDescriptor /FontName /LiberationSans /Flags 32" +
    " /FontBBox [-544 -303 1302 980] /Ascent 905 /Descent -212 /CapHeight 688 /ItalicAngle 0" +
    " /StemV 80 /FontFile2 7 0 R >>");

  // Unfiltered ToUnicode exercises the worker's raw bounded stream font hash.
  const cmap = Buffer.from(`/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
/CMapName /CateFixtureToUnicode def
/CMapType 2 def
1 begincodespacerange
<00> <FF>
endcodespacerange
2 beginbfchar
<41> <03A9>
<42> <03C0>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end
`);
  padTo(9, CMAP_BOUNDARY - 12 - header(8, cmap.length).length);
  stream(8, cmap);
  const compressed = deflateSync(font);
  const fontOptions = ` /Length1 ${font.length} /Filter /FlateDecode`;
  padTo(10, FONT_BOUNDARY - 12 - header(7, compressed.length, fontOptions).length);
  stream(7, compressed, fontOptions);
  if (native) {
    padTo(18, 23 * MIB);
    stream(17, coloredGlyphs("BAB", [29, 181, 153]));
  }
  padTo(11, 25 * MIB);

  const xref = position;
  append(`xref\n0 ${offsets.length}\n0000000000 65535 f \n`);
  for (const offset of offsets.slice(1)) {
    append(`${String(offset).padStart(10, "0")} 00000 n \n`);
  }
  append(`trailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`);
  return {
    length: position,
    read(begin, end) {
      const result = new Uint8Array(end - begin);
      for (const [start, data] of sections) {
        const first = Math.max(begin, start);
        const last = Math.min(end, start + data.length);
        if (last > first) result.set(data.subarray(first - start, last - start), first - begin);
      }
      return result;
    },
  };
}

if (import.meta.main) {
  const [output] = process.argv.slice(2);
  assert.ok(output, "usage: node fixtures/pdf-viewer/embedded-font-pdf.mjs <output.pdf>");
  const fontPath = fileURLToPath(new URL(
    "../../target/pdf-preview-398/pdf/assets/browser/pdf/web/standard_fonts/LiberationSans-Regular.ttf",
    import.meta.url,
  ));
  const fixture = fontPdf(await readPinnedFont(fontPath), { native: true });
  async function* chunks() {
    const size = 64 * 1024;
    for (let begin = 0; begin < fixture.length; begin += size) {
      yield fixture.read(begin, Math.min(fixture.length, begin + size));
    }
  }
  await writeFile(output, chunks(), { flag: "wx", mode: 0o600 });
}
