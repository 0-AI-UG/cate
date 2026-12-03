import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import { overlayBoundedClient } from "./client-bounded-overlay.mjs";
import { overlayWorkerManager } from "./worker-manager-overlay.mjs";

const target = fileURLToPath(new URL("../../target/", import.meta.url));
const pinned = join(target, "pdf-preview-398/pdf/assets/browser/pdf/build");
const scratch = await mkdtemp(join(target, "pdf-worker-manager-"));
after(() => rm(scratch, { recursive: true, force: true }));
const client = join(scratch, "pdf.mjs");
const worker = join(scratch, "pdf.worker.mjs");
await Promise.all([
  writeFile(client, overlayBoundedClient(await readFile(join(pinned, "pdf.mjs"), "utf8"))),
  writeFile(worker, overlayWorkerManager(await readFile(join(pinned, "pdf.worker.mjs"), "utf8"))),
]);
const { getDocument, GlobalWorkerOptions, PDFDataRangeTransport } = await import(pathToFileURL(client));
GlobalWorkerOptions.workerSrc = pathToFileURL(worker).href;
const chunk = 65536;

function virtualPdf(xrefOffset = null, length = 24 * 1024 * 1024) {
  const contentOffset = 4 * chunk;
  const tailOffset = length - 512;
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 48 48] /Resources << >> /Contents 4 0 R >>",
  ];
  const offsets = [0];
  let prefix = "%PDF-1.4\n";
  for (const [index, object] of objects.entries()) {
    offsets[index + 1] = prefix.length;
    prefix += `${index + 1} 0 obj\n${object}\nendobj\n`;
  }
  offsets[5] = prefix.length;
  prefix += "5 0 obj\n<< /Length 0000000000 >>\nstream\n";
  prefix = prefix.replace("0000000000", String(contentOffset - prefix.length).padStart(10, "0"));
  const content = "1 0 0 rg 0 0 48 48 re f\n";
  let middle = "\nendstream\nendobj\n";
  offsets[4] = contentOffset + middle.length;
  middle += `4 0 obj\n<< /Length ${content.length} >>\nstream\n${content}endstream\nendobj\n`;
  offsets[6] = contentOffset + middle.length;
  middle += "6 0 obj\n<< /Length 0000000000 >>\nstream\n";
  middle = middle.replace("0000000000", String(tailOffset - contentOffset - middle.length).padStart(10, "0"));
  let tail = "\nendstream\nendobj\n";
  tail += "xref\n0 7\n0000000000 65535 f \n" + offsets.slice(1)
    .map(offset => String(offset).padStart(10, "0") + " 00000 n \n").join("");
  tail += `trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n${xrefOffset ?? tailOffset + 18}\n%%EOF\n`;
  const text = new TextEncoder();
  const segments = [[0, text.encode(prefix)], [contentOffset, text.encode(middle)], [tailOffset, text.encode(tail)]];
  return {
    length,
    contentOffset,
    read(begin, end) {
      const bytes = new Uint8Array(end - begin);
      for (const [offset, segment] of segments) {
        const start = Math.max(begin, offset);
        const stop = Math.min(end, offset + segment.length);
        if (start < stop) bytes.set(segment.subarray(start - offset, stop - offset), start - begin);
      }
      return bytes;
    },
  };
}

function load(fixture, { residentBytes = 4 * chunk, materializationBytes = chunk, deliver } = {}) {
  const requests = [];
  class Ranges extends PDFDataRangeTransport {
    requestDataRange(begin, end) {
      requests.push([begin, end]);
      queueMicrotask(() => {
        if (deliver) deliver(this, begin, end);
        else this.onDataRange(begin, fixture.read(begin, end));
      });
    }
  }
  const range = new Ranges(fixture.length, fixture.read(0, chunk), true);
  const task = getDocument({
    range, disableStream: true, disableAutoFetch: true, rangeChunkSize: chunk,
    boundedPreview: { residentBytes, materializationBytes },
  });
  return { task, requests };
}

async function withDeadline(promise) {
  let timeout;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timeout = setTimeout(() => reject(new Error("PDF.js operation timed out")), 2000);
    })]);
  } finally {
    clearTimeout(timeout);
  }
}

test("bounded getDocument loads only demanded ranges and rejects whole-document operations", async () => {
  const fixture = virtualPdf();
  const { task, requests } = load(fixture);
  try {
    const doc = await withDeadline(task.promise);
    assert.equal(doc.numPages, 1);
    assert.deepEqual(requests, [[fixture.length - chunk, fixture.length]]);
    const page = await withDeadline(doc.getPage(1));
    const [ops] = await Promise.all([withDeadline(page.getOperatorList()), withDeadline(page.getTextContent())]);
    assert(ops.fnArray.length > 0);
    assert.deepEqual(requests, [[fixture.length - chunk, fixture.length], [fixture.contentOffset, fixture.contentOffset + chunk]]);
    const stats = await task._transport.messageHandler.sendWithPromise("GetBoundedPreviewStats");
    assert.deepEqual(stats, {
      residentBytes: 3 * chunk, peakResidentBytes: 3 * chunk, pendingRangeBytes: 0,
      peakInFlightRangeBytes: chunk, rangeRequests: 2,
    });
    for (const operation of [
      () => doc.getData(), () => doc.saveDocument(), () => doc.getSignatureData("fixture"),
    ]) {
      await assert.rejects(withDeadline(operation()), /unavailable in bounded PDF preview/);
    }
    assert.equal(requests.length, 2);
  } finally {
    await withDeadline(task.destroy());
  }
});

test("ordinary getDocument still exposes complete data and rejects bounded statistics", async () => {
  const fixture = virtualPdf(null, 8 * chunk);
  const task = getDocument({ data: fixture.read(0, fixture.length) });
  try {
    const doc = await withDeadline(task.promise);
    assert.equal(doc.numPages, 1);
    assert.equal((await withDeadline(doc.getDownloadInfo())).length, fixture.length);
    assert.deepEqual(await withDeadline(doc.getData()), fixture.read(0, fixture.length));
    await assert.rejects(withDeadline(task._transport.messageHandler.sendWithPromise("GetBoundedPreviewStats")),
      /Bounded PDF preview is not active/);
  } finally {
    await withDeadline(task.destroy());
  }
});

test("startup short and failed ranges reject without a pending loading promise", async () => {
  const fixture = virtualPdf();
  for (const [deliver, error] of [
    [(transport, begin, end) => transport.onDataRange(begin, fixture.read(begin, end - 1)), /Unexpected PDF range byte count/],
    [(transport, begin) => transport.onDataRangeError(begin, new Error("fixture rejected range")), /fixture rejected range/],
  ]) {
    const { task, requests } = load(fixture, { deliver });
    try {
      await assert.rejects(withDeadline(task.promise), error);
      assert.equal(requests.length, 1);
    } finally {
      await withDeadline(task.destroy());
    }
  }
});

test("resident and contiguous caps fail without fetching a rescue range", async () => {
  const fixture = virtualPdf();
  const startup = load(fixture, { materializationBytes: 128 });
  try {
    await assert.rejects(withDeadline(startup.task.promise), /PDF materialization storage exceeds 128 bytes/);
    assert.deepEqual(startup.requests, []);
  } finally {
    await withDeadline(startup.task.destroy());
  }
  const pageLoad = load(fixture, { residentBytes: 2 * chunk });
  try {
    const doc = await withDeadline(pageLoad.task.promise);
    const page = await withDeadline(doc.getPage(1));
    await assert.rejects(withDeadline(page.getTextContent()), /PDF resident storage exceeds 131072 bytes/);
    assert.equal(pageLoad.requests.length, 1);
  } finally {
    await withDeadline(pageLoad.task.destroy());
  }
});

test("xref failure disables the whole-document recovery path", async () => {
  const fixture = virtualPdf(0);
  const { task, requests } = load(fixture);
  try {
    await assert.rejects(withDeadline(task.promise), /Cross-reference recovery is unavailable/);
    assert.deepEqual(requests, [[fixture.length - chunk, fixture.length]]);
  } finally {
    await withDeadline(task.destroy());
  }
});
