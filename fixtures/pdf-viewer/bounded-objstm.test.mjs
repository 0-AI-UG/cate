import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { deflateSync } from "node:zlib";

import { bootstrapPdfRange } from "./range-bootstrap.mjs";
import { stageBoundedAssets } from "./stage-bounded-assets.mjs";

const MIB = 1024 * 1024;
const CHUNK = 64 * 1024;
const OBJECT_BOUNDARY = 12 * MIB;
const CONTENT_OFFSET = 20 * MIB;
const XREF_OFFSET = 25 * MIB;
const DOCUMENT_URL = "https://pdf-baedd11abe82a5000ccd0eb1e5fd01ad.invalid/document.pdf";
const TEXT = "Cate reads compressed objects on demand";

function objectStreamPdf() {
  const sections = [];
  const offsets = [];
  let position = 0;
  function append(value) {
    const bytes = typeof value === "string" ? Buffer.from(value, "ascii") : value;
    sections.push([position, bytes]);
    position += bytes.length;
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
    assert.equal(position, nextObject);
  }

  append("%PDF-1.7\n");
  append(new Uint8Array([0x25, 0xe2, 0xe3, 0xcf, 0xd3, 0x0a]));
  offsets[1] = position;
  append("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

  const compressedObjects = [
    "<< /Type /Pages /Count 1 /Kids [3 0 R] >>\n",
    "<< /Type /Page /Parent 2 0 R /MediaBox [2 3 422 126] /Rotate 90 /UserUnit 1.5" +
      " /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\n",
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>\n",
  ];
  let objectHeader = "";
  let objectBody = "";
  for (const [index, object] of compressedObjects.entries()) {
    objectHeader += `${index + 2} ${objectBody.length} `;
    objectBody += object;
  }
  const objectStream = deflateSync(objectHeader + objectBody);
  const objectOptions = ` /Type /ObjStm /N 3 /First ${objectHeader.length} /Filter /FlateDecode`;
  padTo(7, OBJECT_BOUNDARY - 8 - header(6, objectStream.length, objectOptions).length);
  stream(6, objectStream, objectOptions);
  assert.ok(objectStream.length > 8, "compressed dictionary data must cross a range boundary");

  padTo(8, CONTENT_OFFSET);
  stream(5, Buffer.from(`BT /F1 13 Tf 10 90 Td (${TEXT}) Tj ET\n`, "ascii"));
  padTo(9, XREF_OFFSET);
  offsets[10] = position;
  const xref = Buffer.alloc(11 * 7);
  xref.writeUInt16BE(65535, 5);
  for (let number = 1; number <= 10; number++) {
    const row = number * 7;
    if (number >= 2 && number <= 4) {
      xref[row] = 2;
      xref.writeUInt32BE(6, row + 1);
      xref.writeUInt16BE(number - 2, row + 5);
    } else {
      xref[row] = 1;
      xref.writeUInt32BE(offsets[number], row + 1);
    }
  }
  stream(10, deflateSync(xref), " /Type /XRef /Size 11 /Root 1 0 R /W [1 4 2] /Filter /FlateDecode");
  append(`startxref\n${XREF_OFFSET}\n%%EOF\n`);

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

test("the staged worker reads compressed xref and object streams before demanding page text", {
  timeout: 10000,
}, async () => {
  const target = fileURLToPath(new URL("../../target/", import.meta.url));
  const scratch = await mkdtemp(join(target, "pdf-bounded-objstm-"));
  try {
    const staged = join(scratch, "stage");
    const descriptor = await stageBoundedAssets(join(target, "pdf-preview-398/pdf"), staged);
    const payload = join(staged, "pdf/assets/browser/pdf");
    const pdfjs = await import(pathToFileURL(join(payload, "build/pdf.mjs")));
    pdfjs.GlobalWorkerOptions.workerSrc = pathToFileURL(join(payload, "build/pdf.worker.mjs")).href;
    const fixture = objectStreamPdf();
    const spans = [];
    const { loadingOptions } = await bootstrapPdfRange(pdfjs, {
      documentUrl: DOCUMENT_URL,
      fetchRange: async (url, { method, headers }) => {
        assert.equal(url, DOCUMENT_URL);
        assert.equal(method, "GET");
        const range = /^bytes=(\d+)-(\d+)$/u.exec(headers.Range);
        assert.ok(range, "the source only allows explicit ranges");
        const begin = Number(range[1]);
        const end = Number(range[2]) + 1;
        assert.ok(end > begin && end - begin <= CHUNK && end <= fixture.length);
        spans.push([begin, end]);
        const response = new Response(fixture.read(begin, end), {
          status: 206,
          headers: {
            "Content-Length": String(end - begin),
            "Content-Range": `bytes ${begin}-${end - 1}/${fixture.length}`,
          },
        });
        Object.defineProperty(response, "url", { value: url });
        return response;
      },
    });
    const task = pdfjs.getDocument({
      ...loadingOptions,
      boundedPreview: { residentBytes: 8 * MIB, materializationBytes: 4 * MIB },
      // Text extraction uses the built-in Helvetica metrics without painting glyphs.
      useSystemFonts: true,
      standardFontDataUrl: join(payload, "web/standard_fonts/"),
    });
    try {
      const document = await task.promise;
      assert.equal(document.numPages, 1);
      const page = await document.getPage(1);
      assert.deepEqual(page.view, [2, 3, 422, 126]);
      assert.equal(page.rotate, 90);
      assert.equal(page.userUnit, 1.5);
      assert.ok(spans.some(([begin]) => begin === OBJECT_BOUNDARY - CHUNK));
      assert.ok(spans.some(([begin]) => begin === OBJECT_BOUNDARY));
      assert.ok(spans.some(([begin]) => begin === XREF_OFFSET));
      assert.ok(spans.every(([begin]) => begin !== CONTENT_OFFSET));

      const { items } = await page.getTextContent();
      const text = items.map(item => item.str).join("");
      assert.equal(text, TEXT);
      assert.ok(spans.some(([begin]) => begin === CONTENT_OFFSET));
      assert.equal(new Set(spans.map(([begin]) => begin)).size, spans.length);
      const transferredBytes = spans.reduce((sum, [begin, end]) => sum + end - begin, 0);
      const stats = await document._transport.messageHandler.sendWithPromise("GetBoundedPreviewStats", null);
      assert.ok(fixture.length > 25 * MIB && transferredBytes < 7 * CHUNK);
      assert.equal(stats.peakResidentBytes, transferredBytes);
      assert.equal(stats.peakInFlightRangeBytes, CHUNK);
      assert.equal(stats.pendingRangeBytes, 0);
      console.log(JSON.stringify({ manifestSha256: descriptor.overlay_sha256, documentBytes: fixture.length,
        text, textSha256: createHash("sha256").update(text).digest("hex"), spans, transferredBytes, stats }));
    } finally {
      await task.destroy();
    }
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
});
