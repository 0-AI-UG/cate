import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import { ATTACHMENT_NAME as filename, ATTACHMENT_TEXT as text, attachmentPdf } from "./attachment-pdf.mjs";
import { stageBoundedAssets } from "./stage-bounded-assets.mjs";

const chunk = 64 * 1024;

test("the outline attachment variant retains names and refuses bounded content before reading it", {
  timeout: 10000,
}, async () => {
  const target = fileURLToPath(new URL("../../target/", import.meta.url));
  const scratch = await mkdtemp(join(target, "pdf-bounded-attachments-"));
  try {
    const destination = join(scratch, "candidate");
    const base = join(target, "pdf-preview-398/pdf");
    await assert.rejects(stageBoundedAssets(base, destination, { blockAttachmentContent: true }), /outline variant/u);
    await stageBoundedAssets(base, destination, { outlineFonts: true, blockAttachmentContent: true });
    const payload = join(destination, "pdf/assets/browser/pdf");
    const pdfjs = await import(pathToFileURL(join(payload, "build/pdf.mjs")));
    pdfjs.GlobalWorkerOptions.workerSrc = pathToFileURL(join(payload, "build/pdf.worker.mjs")).href;
    const { length, read, attachmentOffset } = attachmentPdf();

    const viewer = await readFile(join(payload, "web/viewer.mjs"), "utf8");
    const method = viewer.match(/  async getAttachmentContent\(id\) \{[\s\S]*?\n  \}(?=\n  addLinkAttributes)/u);
    assert.ok(method);
    const viewerLink = documentUrl => Function("cateRangeDocument",
      `return ({ ${method[0]} }).getAttachmentContent;`)(documentUrl);

    const ordinary = pdfjs.getDocument({ data: read(0, length) });
    try {
      const doc = await ordinary.promise;
      assert.equal((await doc.getAttachments()).get(filename).filename, filename);
      const fromViewer = await viewerLink(null).call({ pdfDocument: doc }, filename);
      assert.equal(new TextDecoder().decode(fromViewer), text);
    } finally {
      await ordinary.destroy();
    }

    const ranges = [];
    class RangeTransport extends pdfjs.PDFDataRangeTransport {
      requestDataRange(begin, end) {
        ranges.push([begin, end]);
        queueMicrotask(() => this.onDataRange(begin, read(begin, end)));
      }
    }
    const bounded = pdfjs.getDocument({
      range: new RangeTransport(length, read(0, chunk), true),
      disableStream: true,
      disableAutoFetch: true,
      rangeChunkSize: chunk,
      boundedPreview: { residentBytes: 8 * 1024 ** 2, materializationBytes: 4 * 1024 ** 2 },
    });
    try {
      const doc = await bounded.promise;
      assert.equal((await doc.getAttachments()).get(filename).filename, filename);
      assert.ok(ranges.length > 0);
      assert.ok(ranges.every(([begin, end]) => attachmentOffset < begin || attachmentOffset >= end));
      const before = ranges.length;
      await assert.rejects(doc.getAttachmentContent(filename), /unavailable in bounded PDF preview/u);
      const link = viewerLink("https://pdf-baedd11abe82a5000ccd0eb1e5fd01ad.invalid/document.pdf");
      let calls = 0;
      const result = await link.call({
        pdfDocument: {
          getAttachmentContent() {
            calls++;
          },
        },
      }, filename);
      assert.equal(result, null);
      assert.equal(calls, 0);
      const page = await doc.getPage(1);
      assert.ok((await page.getOperatorList()).fnArray.length > 0);
      assert.equal(ranges.length, before);
    } finally {
      await bounded.destroy();
    }
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
});
