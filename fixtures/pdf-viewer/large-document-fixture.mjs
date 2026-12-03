const MIB = 1024 * 1024;

export const LARGE_DOCUMENT_PAGE_COLORS = Object.freeze([
  Object.freeze([218, 47, 105]),
  Object.freeze([29, 181, 153]),
]);

// Unreferenced streams leave most byte ranges unused during normal rendering.
// Page two's description and contents are far apart, and the xref is last.
export function makeLargeDocumentPdf({ malformedXref = false, extraPaddingMiB = 0 } = {}) {
  if (!Number.isInteger(extraPaddingMiB) || extraPaddingMiB < 0 || extraPaddingMiB > 64) {
    throw new RangeError("Invalid synthetic PDF padding");
  }
  const encoder = new TextEncoder();
  const pieces = [];
  const offsets = [0];
  let position = 0;

  function append(content) {
    const bytes = typeof content === "string" ? encoder.encode(content) : content;
    pieces.push({ position, bytes });
    position += bytes.byteLength;
  }

  function startObject() {
    const number = offsets.length;
    offsets.push(position);
    append(`${number} 0 obj\n`);
  }

  function object(content) {
    startObject();
    append(`${content}\nendobj\n`);
  }

  function page(contentObject) {
    object(`<< /Type /Page /Parent 2 0 R /MediaBox [0 0 540 720] /Resources << >> /Contents ${contentObject} 0 R >>`);
  }

  function colorStream(color) {
    const rgb = color.map(channel => (channel / 255).toFixed(6)).join(" ");
    const content = `${rgb} rg 24 24 492 672 re f\n`;
    object(`<< /Length ${content.length} >>\nstream\n${content}endstream`);
  }

  function padding(length) {
    startObject();
    append(`<< /Length ${length} >>\nstream\n`);
    position += length;
    append("\nendstream\nendobj\n");
  }

  append("%PDF-1.4\n");
  append(new Uint8Array([0x25, 0xe2, 0xe3, 0xcf, 0xd3, 0x0a]));
  object("<< /Type /Catalog /Pages 2 0 R >>");
  object("<< /Type /Pages /Count 2 /Kids [3 0 R 6 0 R] >>");
  page(4);
  colorStream(LARGE_DOCUMENT_PAGE_COLORS[0]);
  padding(12 * MIB);
  page(8);
  padding(8 * MIB);
  colorStream(LARGE_DOCUMENT_PAGE_COLORS[1]);
  padding((5 + extraPaddingMiB) * MIB);

  const xref = position;
  append(`xref\n0 ${offsets.length}\n0000000000 65535 f \n`);
  for (const offset of offsets.slice(1)) {
    append(`${String(offset).padStart(10, "0")} 00000 n \n`);
  }
  append(`trailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${malformedXref ? 0 : xref}\n%%EOF\n`);

  const pdf = new Uint8Array(position);
  for (const { position, bytes } of pieces) pdf.set(bytes, position);
  return pdf;
}
