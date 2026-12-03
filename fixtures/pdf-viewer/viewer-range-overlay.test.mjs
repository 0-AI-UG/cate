import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";
import { applyViewerRangeOverlay, beginViewerRange, viewerRangeDocument } from "./viewer-range-overlay.mjs";

const stagedViewer = process.env.CATE_PDFJS_VIEWER
  ? pathToFileURL(resolve(process.env.CATE_PDFJS_VIEWER))
  : new URL("../../target/pdf-preview-398/pdf/assets/browser/pdf/web/viewer.mjs", import.meta.url);
const source = await readFile(stagedViewer, "utf8");
const patched = await applyViewerRangeOverlay(source);
const origin = "https://pdf-1234567890abcdef1234567890abcdef.invalid";
const viewerEntry = origin + "/web/viewer.html?file=/document.pdf&catePreview=large";
const documentUrl = origin + "/document.pdf";
const chunk = 64 * 1024;
const length = 12 * 1024 * 1024;

const PDFDataRangeTransport = class {
  constructor(length, initialData) {
    this.length = length;
    this.initialData = initialData;
  }
  onDataRange() {
    assert.fail("Invalid range reached PDF.js");
  }
};

function readRange(url, request, total) {
  assert.equal(url, documentUrl);
  assert.equal(request.method, "GET");
  assert.equal(request.credentials, "omit");
  const match = /^bytes=(\d+)-(\d+)$/u.exec(request.headers.Range);
  assert.ok(match);
  const bytes = Number(match[2]) - Number(match[1]) + 1;
  const result = new Response(new Uint8Array(bytes), {
    status: 206,
    headers: {
      "Content-Range": `bytes ${match[1]}-${match[2]}/${total}`,
      "Content-Length": String(bytes),
    },
  });
  Object.defineProperty(result, "url", { value: url });
  return result;
}

function patchedOpen(names, ...values) {
  const begin = patched.indexOf("  async open(args) {");
  const end = patched.indexOf("  async download() {", begin + 1);
  assert.ok(begin !== -1 && end > begin);
  return Function(...names, `return ({ ${patched.slice(begin, end)} }).open;`)(...values);
}

test("only the exact private viewer entry activates the large path and the output parses", async () => {
  assert.equal(viewerRangeDocument(new URL(viewerEntry)), documentUrl);
  for (const invalid of [
    origin + "/web/viewer.html?file=/document.pdf",
    origin + "/web/viewer.html?file=/other.pdf&catePreview=large",
    origin + "/web/viewer.html?file=/document.pdf&catePreview=large&other=1",
    origin + "/other.html?file=/document.pdf&catePreview=large",
    viewerEntry.replace(".invalid", ".example.org"),
    viewerEntry.replace(".invalid", ".invalid:8888"),
  ]) {
    assert.equal(viewerRangeDocument(new URL(invalid)), null, invalid);
  }
  await assert.rejects(applyViewerRangeOverlay(source + "\n"), /Unexpected pinned PDF.js viewer/u);
  const check = spawnSync(process.execPath, ["--input-type=module", "--check"], { input: patched });
  assert.equal(check.status, 0, check.stderr.toString());
});

test("pinned open() keeps the normal URL path and passes only range options in large mode", async () => {
  const options = [];
  const getDocument = value => {
    options.push(value);
    return { promise: Promise.resolve({ numPages: 1 }) };
  };
  const page = new EventTarget();
  const fetchRange = (url, request) => readRange(url, request, length);
  const begin = (viewer, pdfjs, url, page) =>
    beginViewerRange(viewer, pdfjs, url, page, fetchRange);
  const makeOpen = url => patchedOpen([
    "cateRangeDocument", "beginViewerRange", "PDFDataRangeTransport",
    "window", "GlobalWorkerOptions", "AppOptions", "OptionKind", "getDocument",
  ], url, begin, PDFDataRangeTransport, page, {}, {
    getAll: kind => kind === "api" ? { cMapUrl: "./cmaps/" } : {},
  }, { WORKER: "worker", API: "api" }, getDocument);
  const documents = [];
  const viewer = {
    setTitleUsingUrl() {},
    load(doc) { documents.push(doc); },
  };
  await makeOpen(null).call(viewer, { url: documentUrl });
  assert.deepEqual(options[0], { url: documentUrl, cMapUrl: "./cmaps/" });
  delete viewer.pdfLoadingTask;
  await makeOpen(documentUrl).call(viewer, { url: origin + "/another.pdf" });
  assert.equal(options.length, 1);
  await makeOpen(documentUrl).call(viewer, { url: documentUrl });
  assert.equal(options.length, 2);
  assert.equal(Object.hasOwn(options[1], "url"), false);
  assert.equal(options[1].cMapUrl, "./cmaps/");
  assert.equal(options[1].range.length, length);
  assert.equal(options[1].range.initialData.byteLength, chunk);
  assert.equal(options[1].disableStream, true);
  assert.equal(options[1].disableAutoFetch, true);
  assert.equal(options[1].disableRange, false);
  assert.deepEqual(options[1].boundedPreview, {
    residentBytes: 8 * 1024 * 1024,
    materializationBytes: 4 * 1024 * 1024,
  });
  assert.deepEqual(documents, [{ numPages: 1 }, { numPages: 1 }]);
  viewer._cateRangeSession.retire();
});

test("a later malformed range closes the preview and reports the error once", async () => {
  const events = [];
  const { promise: reported, resolve: signalReport } = Promise.withResolvers();
  const alert = { classList: { remove(value) { events.push(value); } } };
  const viewer = {
    appConfig: { viewerAlert: alert },
    l10n: { async get() { return "Could not load the PDF."; } },
    loadingBar: { hide() { events.push("hide"); } },
    async close() {
      events.push("close");
      this._cateRangeSession.retire();
      this._cateRangeSession = null;
    },
    async _documentError(key, { message }) {
      events.push(key, message);
      signalReport();
    },
  };
  const page = new EventTarget();
  const requests = [];
  const session = viewer._cateRangeSession = beginViewerRange(
    viewer, { PDFDataRangeTransport }, documentUrl, page, (url, request) => {
      requests.push(request.headers.Range);
      return readRange(url, request, requests.length === 1 ? length : length + 1);
    },
  );
  const { range } = await session.options;
  await range.requestDataRange(chunk, 2 * chunk);
  await reported;
  await range.requestDataRange(2 * chunk, 3 * chunk);
  page.dispatchEvent(new Event("pagehide"));
  assert.deepEqual(requests, ["bytes=0-65535", "bytes=65536-131071"]);
  assert.deepEqual(events, ["hide", "close", "visuallyHidden", "pdfjs-loading-error",
    "Invalid PDF range response"]);
  assert.equal(alert.textContent, "Could not load the PDF.");
});

test("pagehide cancels the initial range without reporting a document error", async () => {
  const page = new EventTarget();
  const viewer = {
    async close() {
      this._cateRangeSession.retire();
      this._cateRangeSession = null;
    },
  };
  let signal;
  const session = viewer._cateRangeSession = beginViewerRange(
    viewer, { PDFDataRangeTransport }, documentUrl, page, (_url, request) => {
      signal = request.signal;
      return new Promise(() => {});
    },
  );
  page.dispatchEvent(new Event("pagehide"));
  await assert.rejects(session.options, { name: "AbortError" });
  assert.ok(signal.aborted);
  assert.equal(viewer._cateRangeSession, null);
});
