import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import { overlayBoundedClient } from "./client-bounded-overlay.mjs";
import { makeLargeDocumentPdf } from "./large-document-fixture.mjs";
import { bootstrapPdfRange } from "./range-bootstrap.mjs";
import { overlayWorkerManager } from "./worker-manager-overlay.mjs";

const target = fileURLToPath(new URL("../../target/", import.meta.url));
const binaries = join(target, "pdf-preview-398/pdf/assets/browser/pdf/build");
const scratch = await mkdtemp(join(target, "pdf-bounded-preview-"));
after(() => rm(scratch, { force: true, recursive: true }));
const client = join(scratch, "pdf.mjs");
try {
  await writeFile(client, overlayBoundedClient(await readFile(join(binaries, "pdf.mjs"), "utf8")));
  await writeFile(join(scratch, "pdf.worker.mjs"),
    overlayWorkerManager(await readFile(join(binaries, "pdf.worker.mjs"), "utf8")));
} catch (error) {
  await rm(scratch, { force: true, recursive: true });
  throw error;
}
globalThis.DOMMatrix ??= class {};
const pdfjs = await import(pathToFileURL(client));

const DOCUMENT = "https://pdf-baedd11abe82a5000ccd0eb1e5fd01ad.invalid/document.pdf";
const CHUNK = 64 * 1024;
const LIMITS = { residentBytes: 8 * 1024 * 1024, materializationBytes: 4 * 1024 * 1024 };

async function open(bytes, { failRanges = false, holdRanges = false, limits = LIMITS } = {}) {
  const ranges = [];
  const held = Promise.withResolvers();
  const retired = Promise.withResolvers();
  const fetchRange = async (url, { method, headers, signal }) => {
    assert.equal(url, DOCUMENT);
    assert.equal(method, "GET");
    const match = /^bytes=(\d+)-(\d+)$/u.exec(headers.Range);
    assert.ok(match, "only explicit range GETs are available");
    const begin = Number(match[1]);
    const end = Number(match[2]) + 1;
    assert.ok(end > begin && end <= bytes.length && end - begin <= CHUNK);
    ranges.push([begin, end]);
    if (failRanges && begin !== 0) throw new Error("fixture range refused");
    const body = holdRanges && begin !== 0 ? new ReadableStream({
      start() { held.resolve(); },
      cancel() { retired.resolve(signal.aborted); },
    }) : bytes.slice(begin, end);
    const response = new Response(body, {
      status: 206,
      headers: {
        "Content-Length": String(end - begin),
        "Content-Range": `bytes ${begin}-${end - 1}/${bytes.length}`,
      },
    });
    Object.defineProperty(response, "url", { value: DOCUMENT });
    return response;
  };
  const { loadingOptions } = await bootstrapPdfRange(pdfjs, { documentUrl: DOCUMENT, fetchRange });
  const task = pdfjs.getDocument({ ...loadingOptions, boundedPreview: limits });
  return { task, ranges, held: held.promise, retired: retired.promise };
}

test("opens and parses both pages without loading the unused body", { timeout: 10000 }, async () => {
  const bytes = makeLargeDocumentPdf();
  assert.ok(bytes.length > 24 * 1024 * 1024);
  const { task, ranges } = await open(bytes);
  try {
    const document = await task.promise;
    assert.equal(document.numPages, 2);
    for (const number of [1, 2]) {
      const page = await document.getPage(number);
      const operations = await page.getOperatorList();
      const path = operations.fnArray.indexOf(pdfjs.OPS.constructPath);
      assert.ok(path >= 0);
      assert.equal(operations.argsArray[path][0], pdfjs.OPS.fill);
    }
    const before = ranges.length;
    await assert.rejects(document.getData(), /bounded|read.only|preview/i);
    await assert.rejects(document.saveDocument(), /bounded|read.only|preview/i);
    await assert.rejects(document.getDownloadInfo(), /bounded/i);
    assert.equal(ranges.length, before);
    assert.ok(ranges.some(([begin]) => begin > 16 * 1024 * 1024));
    assert.ok(ranges.reduce((total, [begin, end]) => total + end - begin, 0) < 1024 * 1024);
    const stats = await document._transport.messageHandler.sendWithPromise("GetBoundedPreviewStats", null);
    assert.ok(stats.residentBytes > 0 && stats.residentBytes <= LIMITS.residentBytes, JSON.stringify(stats));
  } finally {
    await task.destroy();
  }
});

test("invalid xref and refused range reject the real PDF.js loading task", { timeout: 10000 }, async () => {
  for (const [bytes, options] of [
    [makeLargeDocumentPdf({ malformedXref: true }), {}],
    [makeLargeDocumentPdf(), { failRanges: true }],
    [makeLargeDocumentPdf(), { limits: { ...LIMITS, residentBytes: CHUNK } }],
  ]) {
    const { task, ranges } = await open(bytes, options);
    try {
      await assert.rejects(task.promise);
      assert.ok(ranges.length <= 5, "failure initiated unexpected range requests");
    } finally {
      await task.destroy();
    }
  }
});

test("a page that exceeds its worker budget rejects instead of returning partial operators",
  { timeout: 10000 }, async () => {
    const { task } = await open(makeLargeDocumentPdf(), {
      limits: { ...LIMITS, residentBytes: 4 * CHUNK },
    });
    try {
      const document = await task.promise;
      const page = await document.getPage(2);
      await assert.rejects(page.getOperatorList(), /resident storage exceeds/);
    } finally {
      await task.destroy();
    }
  });

test("closing releases a held body", { timeout: 10000 }, async () => {
  const { task, held, retired } = await open(makeLargeDocumentPdf(), { holdRanges: true });
  task.promise.catch(() => {});
  await held;
  await task.destroy();
  assert.equal(await retired, true);
});
