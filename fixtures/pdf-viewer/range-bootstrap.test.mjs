import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";
import { bootstrapPdfRange } from "./range-bootstrap.mjs";

const pinned = process.env.CATE_PDFJS_MODULE
  ? pathToFileURL(resolve(process.env.CATE_PDFJS_MODULE))
  : new URL("../../target/pdf-preview-398/pdf/assets/browser/pdf/build/pdf.mjs", import.meta.url);
const moduleBytes = await readFile(pinned);
assert.equal(createHash("sha256").update(moduleBytes).digest("hex"),
  "f1ee2b86d34109a9d3475b23f26882e1c8df38e051a74e4f1e8fd72c9a51885a");
globalThis.DOMMatrix ??= class {};
const pdfjs = await import(pinned.href);
assert.equal(pdfjs.version, "6.5.438");

const CHUNK = 64 * 1024;
const DOCUMENT_URL = "https://pdf-abcdef0123456789abcdef0123456789.invalid/document.pdf";
const opts = { documentUrl: DOCUMENT_URL, length: 3 * CHUNK };

function response(begin, end, total, changes = {}) {
  const { body = new Uint8Array(end - begin), status = 206, url = DOCUMENT_URL,
    redirected = false, headers = {} } = changes;
  const result = new Response(body, {
    status,
    headers: {
      "Content-Length": String(end - begin),
      "Content-Range": `bytes ${begin}-${end - 1}/${total}`,
      ...headers,
    },
  });
  Object.defineProperties(result, { url: { value: url }, redirected: { value: redirected } });
  return result;
}

function rangeFetch(makeResponse) {
  const calls = [];
  const fetchRange = async (url, request) => {
    assert.equal(url, DOCUMENT_URL);
    assert.equal(request.method, "GET");
    assert.equal(request.redirect, "error");
    assert.equal(request.credentials, "omit");
    const span = /^bytes=(\d+)-(\d+)$/u.exec(request.headers.Range);
    assert.ok(span, "every GET must have an explicit byte range");
    const begin = Number(span[1]);
    const end = Number(span[2]) + 1;
    calls.push([begin, end]);
    return makeResponse(begin, end, request.signal);
  };
  return { calls, fetchRange };
}

function fixturePdf() {
  let pdf = "%PDF-1.7\n%" + "x".repeat(2 * CHUNK + 11) + "\n";
  const offsets = [];
  for (const object of [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 144 144] >>",
  ]) {
    offsets.push(pdf.length);
    pdf += `${offsets.length} 0 obj\n${object}\nendobj\n`;
  }
  const xref = pdf.length;
  pdf += "xref\n0 4\n0000000000 65535 f \n";
  for (const offset of offsets) pdf += `${String(offset).padStart(10, "0")} 00000 n \n`;
  pdf += `trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return new TextEncoder().encode(pdf);
}

test("pinned PDF.js opens a range-only document with its exact first chunk", { timeout: 10_000 }, async () => {
  const bytes = fixturePdf();
  const { calls, fetchRange } = rangeFetch((begin, end) =>
    response(begin, end, bytes.length, { body: bytes.slice(begin, end) }));
  const { loadingOptions, failed } = await bootstrapPdfRange(pdfjs, {
    documentUrl: DOCUMENT_URL, fetchRange,
  });
  assert.deepEqual(calls, [[0, CHUNK]]);
  const { range } = loadingOptions;
  assert.ok(range instanceof pdfjs.PDFDataRangeTransport);
  assert.equal(range.length, bytes.length);
  assert.deepEqual(range.initialData, bytes.slice(0, CHUNK));
  assert.throws(() => { range.length = 123; }, TypeError);
  const task = pdfjs.getDocument(loadingOptions);
  try {
    const doc = await Promise.race([task.promise, failed]);
    assert.equal(doc.numPages, 1);
    assert.deepEqual((await doc.getPage(1)).view, [0, 0, 144, 144]);
    assert.ok(calls.length > 1, "PDF.js must fetch a range past the verified prefix");
    assert.ok(calls.every(([begin, end]) => end <= bytes.length && end - begin < bytes.length));
  } finally {
    await task.destroy();
  }
  await assert.rejects(failed, { name: "AbortError" });
});

test("bootstrap rejects invalid responses and never retries without Range", async () => {
  for (const changes of [
    { status: 200 },
    { status: 416 },
    { redirected: true },
    { url: DOCUMENT_URL + "?changed" },
    { headers: { "Content-Range": `bytes 1-${CHUNK}/${opts.length}` } },
    { headers: { "Content-Range": `bytes 0-${CHUNK - 1}/${opts.length + 1}` } },
    { headers: { "Content-Length": String(CHUNK - 1) } },
    { headers: { "Content-Encoding": "gzip" } },
    { body: new Uint8Array(CHUNK - 1) },
    { body: new Uint8Array(CHUNK + 1) },
  ]) {
    const { calls, fetchRange } = rangeFetch((begin, end) =>
      response(begin, end, opts.length, changes));
    await assert.rejects(bootstrapPdfRange(pdfjs, { ...opts, fetchRange }),
      /Invalid PDF range response|Truncated PDF range body|Oversized PDF range body/u);
    assert.deepEqual(calls, [[0, CHUNK]]);
  }
});

test("bootstrap rejects invalid discovered totals before reading a response body", async () => {
  for (const total of ["*", "000196608", CHUNK - 1, CHUNK, 1024 ** 3 + 1, "99999999999999999"]) {
    let wasCancelled = false;
    const body = new ReadableStream({
      pull() { assert.fail("invalid total reached the range body"); },
      cancel() { wasCancelled = true; },
    }, { highWaterMark: 0 });
    const { calls, fetchRange } = rangeFetch((begin, end) => response(begin, end, total, { body }));
    await assert.rejects(bootstrapPdfRange(pdfjs, { documentUrl: DOCUMENT_URL, fetchRange }),
      /Invalid PDF range response/u);
    assert.deepEqual(calls, [[0, CHUNK]]);
    assert.ok(wasCancelled);
  }
});

test("only the canonical admitted URL and a valid optional length can start a GET", async () => {
  const { calls, fetchRange } = rangeFetch(() => assert.fail("invalid capture reached GET"));
  for (const bad of [
    { documentUrl: DOCUMENT_URL + "#page=1" },
    { documentUrl: DOCUMENT_URL + "?file=other" },
    { documentUrl: DOCUMENT_URL + "\n" },
    { documentUrl: DOCUMENT_URL.replace(".invalid", ".example") },
    { documentUrl: DOCUMENT_URL.replace("https:", "http:") },
    { length: null },
    { length: CHUNK },
    { length: 1024 ** 3 + 1 },
  ]) {
    await assert.rejects(bootstrapPdfRange(pdfjs, { ...opts, ...bad, fetchRange }),
      /Invalid PDF range capture/u);
  }
  assert.deepEqual(calls, []);
});

test("changed range totals and oversized requests retire the transport", async () => {
  for (const oversized of [false, true]) {
    const length = 24 * CHUNK;
    const { calls, fetchRange } = rangeFetch((begin, end) =>
      response(begin, end, begin === 0 ? length : length + 1));
    const { loadingOptions: { range }, failed } =
      await bootstrapPdfRange(pdfjs, { ...opts, length, fetchRange });
    const delivered = [];
    range.transportReady(event => delivered.push(event));
    await range.requestDataRange(CHUNK, oversized ? 19 * CHUNK : 2 * CHUNK);
    await assert.rejects(failed, oversized ? /Invalid PDF range/u : /Invalid PDF range response/u);
    await range.requestDataRange(2 * CHUNK, 3 * CHUNK);
    assert.deepEqual(delivered, []);
    assert.deepEqual(calls, oversized ? [[0, CHUNK]] : [[0, CHUNK], [CHUNK, 2 * CHUNK]]);
  }
});

test("cancellation rejects a pending bootstrap and stops a late PDF.js range", async () => {
  const cancelled = new AbortController();
  const { promise: firstFetch, resolve: supplyFirst } = Promise.withResolvers();
  const { calls, fetchRange } = rangeFetch(() => firstFetch);
  const opening = bootstrapPdfRange(pdfjs, { ...opts, fetchRange, signal: cancelled.signal });
  cancelled.abort();
  await assert.rejects(opening, { name: "AbortError" });
  supplyFirst(response(0, CHUNK, opts.length));
  assert.deepEqual(calls, [[0, CHUNK]]);

  const { promise: laterFetch, resolve: supplyLater } = Promise.withResolvers();
  const { calls: laterCalls, fetchRange: laterRange } = rangeFetch((begin, end) =>
    begin === 0 ? response(begin, end, opts.length) : laterFetch);
  const { loadingOptions: { range }, failed } =
    await bootstrapPdfRange(pdfjs, { ...opts, fetchRange: laterRange });
  const delivered = [];
  range.transportReady(event => delivered.push(event));
  const pending = range.requestDataRange(CHUNK, 2 * CHUNK);
  range.abort();
  await assert.rejects(failed, { name: "AbortError" });
  supplyLater(response(CHUNK, 2 * CHUNK, opts.length));
  await pending;
  await range.requestDataRange(2 * CHUNK, 3 * CHUNK);
  assert.deepEqual(delivered, []);
  assert.deepEqual(laterCalls, [[0, CHUNK], [CHUNK, 2 * CHUNK]]);
});

test("bootstrap waits for EOF and cancellation releases a stalled range body", async () => {
  const controller = new AbortController();
  const { promise: waitingForEof, resolve: markWaiting } = Promise.withResolvers();
  const { promise: released, resolve: markReleased } = Promise.withResolvers();
  const body = new ReadableStream({
    start(stream) { stream.enqueue(new Uint8Array(CHUNK)); },
    pull() { markWaiting(); },
    cancel(reason) { markReleased(reason); },
  }, { highWaterMark: 0 });
  const { fetchRange } = rangeFetch((begin, end) => response(begin, end, opts.length, { body }));
  const opening = bootstrapPdfRange(pdfjs, { ...opts, fetchRange, signal: controller.signal });
  assert.equal(await Promise.race([waitingForEof.then(() => "stalled"), opening]), "stalled");
  controller.abort();
  await assert.rejects(opening, { name: "AbortError" });
  assert.equal(await released, controller.signal.reason);
});

test("a fifth concurrent range retires the transport and cancels outstanding requests", async () => {
  const length = 8 * CHUNK;
  const signals = [];
  const { calls, fetchRange } = rangeFetch((begin, end, signal) => {
    if (begin === 0) return response(begin, end, length);
    signals.push(signal);
    return new Promise((resolve, reject) => {
      signal.addEventListener("abort", () => reject(signal.reason), { once: true });
    });
  });
  const { loadingOptions: { range }, failed } =
    await bootstrapPdfRange(pdfjs, { documentUrl: DOCUMENT_URL, fetchRange });
  const delivered = [];
  range.transportReady(event => delivered.push(event));
  await Promise.all([1, 2, 3, 4, 5].map(index => range.requestDataRange(index * CHUNK, (index + 1) * CHUNK)));
  await assert.rejects(failed, /Too many concurrent PDF ranges/u);
  assert.deepEqual(delivered, []);
  assert.deepEqual(calls, [[0, CHUNK], [CHUNK, 2 * CHUNK], [2 * CHUNK, 3 * CHUNK],
    [3 * CHUNK, 4 * CHUNK], [4 * CHUNK, 5 * CHUNK]]);
  assert.ok(signals.every(signal => signal.aborted));
});
