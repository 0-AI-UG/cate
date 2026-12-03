import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";

const CHUNK = 64 * 1024;
const MIB = 1024 * 1024;
export const ATTACHMENT_NAME = "sample.txt";
export const ATTACHMENT_TEXT = "A note in a PDF.\n";

export function attachmentPdf({ native = false } = {}) {
  const pages = native
    ? [[218, 47, 105], [96, 103, 126], [96, 103, 126], [29, 181, 153]]
    : [[0, 0, 255]];
  const [width, height] = native ? [540, 720] : [100, 100];
  const sections = [];
  const offsets = [0];
  let position = 0;
  const streamEnd = "\nendstream\nendobj\n";
  function append(value) {
    const bytes = Buffer.from(value, "ascii");
    sections.push([position, bytes]);
    position += bytes.length;
  }
  function object(number, body) {
    offsets[number] = position;
    append(`${number} 0 obj\n${body}\nendobj\n`);
  }
  function streamHeader(number, size, dictionary = "") {
    return `${number} 0 obj\n<< /Length ${size}${dictionary} >>\nstream\n`;
  }
  function stream(number, body, dictionary) {
    offsets[number] = position;
    append(streamHeader(number, body.length, dictionary));
    append(body);
    append(streamEnd);
  }
  function padTo(number, end) {
    offsets[number] = position;
    const length = end - position - streamHeader(number, "0000000000").length - streamEnd.length;
    assert.ok(length >= 0);
    append(streamHeader(number, String(length).padStart(10, "0")));
    position += length;
    append(streamEnd);
    assert.equal(position, end);
  }

  append("%PDF-1.4\n");
  object(1, `<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(${ATTACHMENT_NAME}) 3 0 R] >> >> >>`);
  const kids = pages.map((_, index) => `${5 + index * 2} 0 R`).join(" ");
  object(2, `<< /Type /Pages /Count ${pages.length} /Kids [${kids}] >>`);
  object(3, `<< /Type /Filespec /F (${ATTACHMENT_NAME}) /EF << /F 4 0 R >> >>`);
  for (const [index, rgb] of pages.entries()) {
    const page = 5 + index * 2;
    object(page, `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${width} ${height}]` +
      ` /Resources << >> /Contents ${page + 1} 0 R >>`);
    const color = rgb.map(channel => (channel / 255).toFixed(6)).join(" ");
    stream(page + 1, `${color} rg 0 0 ${width} ${height} re f`);
  }
  const padding = offsets.length;
  const attachmentOffset = native ? 20 * MIB : 2 * CHUNK;
  padTo(padding, attachmentOffset);
  stream(4, ATTACHMENT_TEXT, " /Type /EmbeddedFile");
  padTo(padding + 1, native ? 25 * MIB : 5 * CHUNK);
  const xref = position;
  append(`xref\n0 ${offsets.length}\n0000000000 65535 f \n`);
  for (const offset of offsets.slice(1)) {
    append(`${String(offset).padStart(10, "0")} 00000 n \n`);
  }
  append(`trailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`);

  return {
    attachmentOffset,
    length: position,
    read(begin, end) {
      const output = new Uint8Array(end - begin);
      for (const [offset, bytes] of sections) {
        const start = Math.max(begin, offset);
        const stop = Math.min(end, offset + bytes.length);
        if (start < stop) output.set(bytes.subarray(start - offset, stop - offset), start - begin);
      }
      return output;
    },
  };
}

if (import.meta.main) {
  const [output] = process.argv.slice(2);
  assert.ok(output, "usage: node fixtures/pdf-viewer/attachment-pdf.mjs <output.pdf>");
  const fixture = attachmentPdf({ native: true });
  async function* chunks() {
    for (let begin = 0; begin < fixture.length; begin += CHUNK) {
      yield fixture.read(begin, Math.min(fixture.length, begin + CHUNK));
    }
  }
  await writeFile(output, chunks(), { flag: "wx", mode: 0o600 });
}
