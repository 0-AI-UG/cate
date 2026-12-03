import { getDocument, GlobalWorkerOptions, PDFDataRangeTransport, version } from "/build/pdf.mjs";

const CHUNK = 64 * 1024;
const MAX_RANGE = 1024 * 1024;
GlobalWorkerOptions.workerSrc = new URL("/range-worker.mjs", location.href).href;

function check(condition, message) {
  if (!condition) throw new Error(message);
}

async function range(begin, end, signal, hold = false) {
  check(end > begin && end - begin <= MAX_RANGE, `range exceeds fixture limit: ${begin}-${end}`);
  const response = await fetch(hold ? "/document.pdf?hold" : "/document.pdf", {
    headers: { Range: `bytes=${begin}-${end - 1}` },
    redirect: "error",
    signal,
  });
  const span = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(response.headers.get("Content-Range"));
  check(response.status === 206 && span && Number(span[1]) === begin && Number(span[2]) === end - 1,
    `unexpected response for range ${begin}-${end}`);
  check(Number(response.headers.get("Content-Length")) === end - begin, "wrong range length");
  return { response, total: Number(span[3]) };
}

class Transport extends PDFDataRangeTransport {
  controller = new AbortController();
  firstHeaders = Promise.withResolvers();
  closedBody = Promise.withResolvers();
  failure = Promise.withResolvers();
  requested = [];
  received = [];
  aborts = 0;

  constructor(total, prefix, hold) {
    super(total, prefix, true);
    this.hold = hold;
  }

  async requestDataRange(begin, end) {
    const { signal } = this.controller;
    this.requested.push([begin, end]);
    try {
      const { response, total } = await range(begin, end, signal, this.hold);
      check(total === this.length, "document total changed during range load");
      this.firstHeaders.resolve();
      const bytes = new Uint8Array(await response.arrayBuffer());
      check(bytes.byteLength === end - begin, "truncated range body");
      if (!signal.aborted) {
        this.received.push([begin, end]);
        this.onDataRange(begin, bytes);
      }
    } catch (error) {
      if (signal.aborted && error.name === "AbortError") {
        this.closedBody.resolve(error.name);
      } else {
        this.failure.reject(error);
      }
    }
  }

  abort() {
    this.aborts++;
    this.controller.abort();
  }
}

function load(transport) {
  return getDocument({
    range: transport,
    rangeChunkSize: CHUNK,
    disableStream: true,
    disableAutoFetch: true,
  });
}

async function characterize() {
  const { response, total } = await range(0, CHUNK);
  const prefix = new Uint8Array(await response.arrayBuffer());
  check(total > 8 * 1024 * 1024 && prefix.byteLength === CHUNK, "expected a large PDF with a small prefix");

  const diagnostics = new BroadcastChannel("cate-pdf-range-fixture");
  const transport = new Transport(total, prefix.slice(), false);
  const task = load(transport);
  let backingBytes;
  try {
    const doc = await Promise.race([task.promise, transport.failure.promise]);
    check(task._worker?.port instanceof Worker, "PDF.js did not use a dedicated browser worker");
    check(doc.numPages === 1, "fixture must have exactly one page");
    const page = await doc.getPage(1);
    const viewport = page.getViewport({ scale: 1 });
    const canvas = document.createElement("canvas");
    canvas.width = viewport.width;
    canvas.height = viewport.height;
    await page.render({ canvas, viewport }).promise;
    const pixel = canvas.getContext("2d").getImageData(24, 24, 1, 1).data;
    check(String(pixel) === "255,0,0,255", `expected red page pixels, got ${pixel}`);
    const observed = new Promise(resolve => diagnostics.addEventListener("message", event => resolve(event.data), { once: true }));
    diagnostics.postMessage("sample");
    backingBytes = await observed;
    check(backingBytes.includes(total), `no live worker allocation matched document length ${total}`);
  } finally {
    diagnostics.close();
    await task.destroy();
  }
  const transferredBytes = CHUNK + transport.received.reduce((sum, [begin, end]) => sum + end - begin, 0);
  check(transferredBytes <= MAX_RANGE && transport.received.length > 0, "PDF.js did not stay within the range fixture budget");

  const waiting = new Transport(total, prefix, true);
  const cancelled = load(waiting);
  cancelled.promise.catch(() => {});
  try {
    await Promise.race([waiting.firstHeaders.promise, waiting.failure.promise]);
    check(waiting.received.length === 0, "held range finished before close");
  } finally {
    await cancelled.destroy();
  }
  const cancellation = await Promise.race([waiting.closedBody.promise, waiting.failure.promise]);
  check(waiting.aborts > 0 && waiting.received.length === 0, "close did not abort the held range");
  return {
    version, documentBytes: total, transferredBytes, liveWorkerBackingBytes: backingBytes,
    ranges: transport.received, cancelRange: waiting.requested, cancellation,
  };
}

const result = await characterize().catch(error => ({ error: String(error.stack ?? error) }));
await fetch("/result", { method: "POST", body: JSON.stringify(result) });
