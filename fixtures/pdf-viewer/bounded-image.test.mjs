import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { deflateSync } from "node:zlib";

import { stageBoundedAssets } from "./stage-bounded-assets.mjs";
import { bootstrapPdfRange } from "./range-bootstrap.mjs";

const MIB = 1024 * 1024;
const CHUNK = 64 * 1024;
const WIDTH = 96;
const HEIGHT = 64;
const DOCUMENT_URL = "https://pdf-baedd11abe82a5000ccd0eb1e5fd01ad.invalid/document.pdf";
const LIMITS = { residentBytes: 8 * MIB, materializationBytes: 4 * MIB };
const IMAGE_BOUNDARY = 20 * MIB;

function imagePdf() {
  const pixelBytes = new Uint8Array(WIDTH * HEIGHT * 4);
  const predictorRows = new Uint8Array(HEIGHT * (1 + 3 * WIDTH));
  const opacity = new Uint8Array(WIDTH * HEIGHT);
  for (let y = 0; y < HEIGHT; y++) {
    const rowStart = y * (1 + 3 * WIDTH);
    predictorRows[rowStart] = 1;
    let previous = [0, 0, 0];
    for (let x = 0; x < WIDTH; x++) {
      const pixel = y * WIDTH + x;
      const rgb = [(x * 13 + y * 7) & 255, (x * x + y * 3) & 255, (x + 17 * y) & 255];
      const alpha = 64 + (x * 5 + y * 7) % 192;
      pixelBytes.set([...rgb, alpha], pixel * 4);
      opacity[pixel] = alpha;
      for (let channel = 0; channel < 3; channel++) {
        predictorRows[rowStart + 1 + 3 * x + channel] = rgb[channel] - previous[channel];
      }
      previous = rgb;
    }
  }

  const rgbBody = deflateSync(predictorRows);
  const alphaBody = deflateSync(opacity);
  const sections = [];
  const offsets = [0];
  let position = 0;
  function append(contents) {
    const bytes = typeof contents === "string" ? Buffer.from(contents, "ascii") : contents;
    sections.push([position, bytes]);
    position += bytes.length;
  }
  function dictionary(number, body) {
    offsets[number] = position;
    append(`${number} 0 obj\n${body}\nendobj\n`);
  }
  function streamHeader(number, length, options = "") {
    return `${number} 0 obj\n<< /Length ${length}${options} >>\nstream\n`;
  }
  const streamEnd = "\nendstream\nendobj\n";
  function stream(number, body, options = "") {
    offsets[number] = position;
    append(streamHeader(number, body.length, options));
    append(body);
    append(streamEnd);
  }
  function padding(number, length) {
    offsets[number] = position;
    append(streamHeader(number, String(length).padStart(10, "0")));
    position += length;
    append(streamEnd);
  }

  append("%PDF-1.4\n");
  append(new Uint8Array([0x25, 0xe2, 0xe3, 0xcf, 0xd3, 0x0a]));
  dictionary(1, "<< /Type /Catalog /Pages 2 0 R >>");
  dictionary(2, "<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
  dictionary(3, `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${WIDTH} ${HEIGHT}]` +
    " /Resources << /XObject << /Scan 5 0 R >> >> /Contents 4 0 R >>");
  stream(4, Buffer.from(`q ${WIDTH} 0 0 ${HEIGHT} 0 0 cm /Scan Do Q\n`));
  const image = ` /Type /XObject /Subtype /Image /Width ${WIDTH} /Height ${HEIGHT} /BitsPerComponent 8 /Filter /FlateDecode`;
  const rgbOptions = image + ` /ColorSpace /DeviceRGB /SMask 6 0 R` +
    ` /DecodeParms << /Predictor 15 /Colors 3 /BitsPerComponent 8 /Columns ${WIDTH} >>`;
  const rgbStart = IMAGE_BOUNDARY - 8;
  const gap = rgbStart - position - streamHeader(7, "0000000000").length - streamEnd.length -
    streamHeader(5, rgbBody.length, rgbOptions).length;
  padding(7, gap);
  stream(5, rgbBody, rgbOptions);
  assert.equal(offsets[5] + streamHeader(5, rgbBody.length, rgbOptions).length, rgbStart);
  assert.ok(rgbBody.length > 8, "the compressed image must straddle the range boundary");
  stream(6, alphaBody, image + " /ColorSpace /DeviceGray");
  padding(8, 5 * MIB);

  const xref = position;
  append(`xref\n0 ${offsets.length}\n0000000000 65535 f \n`);
  for (const offset of offsets.slice(1)) {
    append(`${String(offset).padStart(10, "0")} 00000 n \n`);
  }
  append(`trailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`);

  return {
    length: position,
    pixelBytes,
    read(begin, end) {
      const bytes = new Uint8Array(end - begin);
      for (const [start, data] of sections) {
        const first = Math.max(begin, start);
        const last = Math.min(end, start + data.length);
        if (last > first) bytes.set(data.subarray(first - start, last - start), first - begin);
      }
      return bytes;
    },
  };
}

test("the staged bounded worker decodes a late Flate image and its alpha mask", { timeout: 10000 }, async () => {
  const target = fileURLToPath(new URL("../../target/", import.meta.url));
  const scratch = await mkdtemp(join(target, "pdf-bounded-image-"));
  try {
    const candidate = join(scratch, "stage");
    const descriptor = await stageBoundedAssets(join(target, "pdf-preview-398/pdf"), candidate);
    const build = join(candidate, "pdf/assets/browser/pdf/build");
    const pdfjs = await import(pathToFileURL(join(build, "pdf.mjs")));
    pdfjs.GlobalWorkerOptions.workerSrc = pathToFileURL(join(build, "pdf.worker.mjs")).href;
    const fixture = imagePdf();
    const spans = [];
    const { loadingOptions } = await bootstrapPdfRange(pdfjs, {
      documentUrl: DOCUMENT_URL,
      fetchRange: async (url, { method, headers }) => {
        assert.equal(url, DOCUMENT_URL);
        assert.equal(method, "GET");
        const match = /^bytes=(\d+)-(\d+)$/u.exec(headers.Range);
        assert.ok(match, "only explicit range requests are admitted");
        const begin = Number(match[1]);
        const end = Number(match[2]) + 1;
        assert.ok(end > begin && end <= fixture.length && end - begin <= CHUNK);
        spans.push([begin, end]);
        const response = new Response(fixture.read(begin, end), {
          status: 206,
          headers: {
            "Content-Length": String(end - begin),
            "Content-Range": `bytes ${begin}-${end - 1}/${fixture.length}`,
          },
        });
        Object.defineProperty(response, "url", { value: DOCUMENT_URL });
        return response;
      },
    });
    const task = pdfjs.getDocument({ ...loadingOptions, boundedPreview: LIMITS,
      isImageDecoderSupported: false, isOffscreenCanvasSupported: false });
    try {
      const document = await task.promise;
      const page = await document.getPage(1);
      assert.equal(document.numPages, 1);
      assert.ok(spans.every(([begin]) => begin !== IMAGE_BOUNDARY - CHUNK && begin !== IMAGE_BOUNDARY),
        "image ranges must stay dormant until operators are requested");
      const operators = await page.getOperatorList();
      const imageIndex = operators.fnArray.indexOf(pdfjs.OPS.paintImageXObject);
      assert.ok(imageIndex >= 0, "page must include the actual image paint operator");
      const [imageId, width, height] = operators.argsArray[imageIndex];
      assert.deepEqual([width, height], [WIDTH, HEIGHT]);
      const decoded = await new Promise((resolve, reject) => page.objs.get(imageId, resolve, reject));
      assert.ok(decoded, "worker must deliver a decoded image rather than a missing image placeholder");
      assert.deepEqual([decoded.width, decoded.height], [WIDTH, HEIGHT]);
      assert.equal(decoded.kind, pdfjs.ImageKind.RGBA_32BPP);
      assert.deepEqual(new Uint8Array(decoded.data), fixture.pixelBytes);
      assert.ok(spans.some(([begin]) => begin === IMAGE_BOUNDARY - CHUNK));
      assert.ok(spans.some(([begin]) => begin === IMAGE_BOUNDARY));
      const beforeExport = spans.length;
      await assert.rejects(document.getData(), /unavailable in bounded PDF preview/);
      assert.equal(spans.length, beforeExport);
      const stats = await document._transport.messageHandler.sendWithPromise("GetBoundedPreviewStats", null);
      const transferredBytes = spans.reduce((total, [begin, end]) => total + end - begin, 0);
      assert.ok(fixture.length >= 25 * MIB && transferredBytes <= 5 * CHUNK);
      assert.equal(stats.peakResidentBytes, transferredBytes);
      assert.equal(stats.peakInFlightRangeBytes, CHUNK);
      assert.equal(stats.pendingRangeBytes, 0);
      console.log(JSON.stringify({ manifestSha256: descriptor.overlay_sha256, documentBytes: fixture.length,
        verifiedPixels: WIDTH * HEIGHT,
        rgbaSha256: createHash("sha256").update(decoded.data).digest("hex"), transferredBytes, spans, stats }));
    } finally {
      await task.destroy();
    }
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
});
