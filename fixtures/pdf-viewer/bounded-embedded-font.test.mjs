import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";

import { CMAP_BOUNDARY, FONT_BOUNDARY, FONT_SHA256, fontPdf, readPinnedFont } from "./embedded-font-pdf.mjs";
import { bootstrapPdfRange } from "./range-bootstrap.mjs";
import { stageBoundedAssets } from "./stage-bounded-assets.mjs";

const MIB = 1024 * 1024;
const CHUNK = 64 * 1024;
const DOCUMENT_URL = "https://pdf-baedd11abe82a5000ccd0eb1e5fd01ad.invalid/document.pdf";
const RECONSTRUCTED_SHA256 = "fed92e440a87865ea3c03b3c9f85c736aa03e7f7438216e41cf015d4f016739f";
const TEXT = "Ωπ";
const hash = data => createHash("sha256").update(data).digest("hex");

async function verifyEmbeddedFont() {
  const target = fileURLToPath(new URL("../../target/", import.meta.url));
  const scratch = await mkdtemp(join(target, "pdf-bounded-embedded-font-"));
  try {
    const staged = join(scratch, "stage");
    const descriptor = await stageBoundedAssets(join(target, "pdf-preview-398/pdf"), staged, { outlineFonts: true });
    const payload = join(staged, "pdf/assets/browser/pdf");
    const viewer = await readFile(join(payload, "web/viewer.mjs"), "utf8");
    assert.ok(viewer.includes("getDocument({ ...apiParams, ...options, disableFontFace: true })"));
    assert.ok(viewer.includes("getDocument({\n        ...apiParams,\n        ...args\n      })"));
    const sourceFont = await readPinnedFont(join(payload, "web/standard_fonts/LiberationSans-Regular.ttf"));
    const fixture = fontPdf(sourceFont);
    const pdfjs = await import(pathToFileURL(join(payload, "build/pdf.mjs")));
    pdfjs.GlobalWorkerOptions.workerSrc = pathToFileURL(join(payload, "build/pdf.worker.mjs")).href;
    const spans = [];
    const { loadingOptions } = await bootstrapPdfRange(pdfjs, {
      documentUrl: DOCUMENT_URL,
      fetchRange: async (url, { method, headers }) => {
        assert.equal(url, DOCUMENT_URL);
        assert.equal(method, "GET");
        const range = /^bytes=(\d+)-(\d+)$/u.exec(headers.Range);
        assert.ok(range, "only range reads are admitted");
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
      disableFontFace: true,
      fontExtraProperties: true,
    });
    try {
      const doc = await task.promise;
      const page = await doc.getPage(1);
      const fontRanges = [CMAP_BOUNDARY - CHUNK, CMAP_BOUNDARY, FONT_BOUNDARY - CHUNK, FONT_BOUNDARY];
      assert.ok(spans.every(([begin]) => !fontRanges.includes(begin)), "font must wait for page demand");
      const { items } = await page.getTextContent();
      assert.equal(items.map(item => item.str).join(""), TEXT);
      const ops = await page.getOperatorList();
      const fontIndex = ops.fnArray.indexOf(pdfjs.OPS.setFont);
      const textIndex = ops.fnArray.indexOf(pdfjs.OPS.showText);
      assert.ok(fontIndex >= 0 && textIndex >= 0);
      const glyphs = ops.argsArray[textIndex][0];
      assert.deepEqual(glyphs.map(glyph => [glyph.originalCharCode, glyph.unicode, glyph.isInFont]),
        [[65, "Ω", true], [66, "π", true]]);
      const [fontId] = ops.argsArray[fontIndex];
      const decoded = await new Promise((resolve, reject) => page.commonObjs.get(fontId, resolve, reject));
      assert.equal(decoded.missingFile, false);
      assert.equal(decoded.type, "TrueType");
      assert.equal(decoded.systemFontInfo, null);
      assert.equal(decoded.disableFontFace, true);
      const outlineSizes = await Promise.all(glyphs.map(async glyph => {
        const key = `${fontId}_path_${glyph.fontChar}`;
        const outline = await new Promise((resolve, reject) => page.commonObjs.get(key, resolve, reject));
        return outline.path.length;
      }));
      assert.deepEqual(outlineSizes, [83, 193]);
      assert.equal(decoded.data.length, 122196);
      assert.deepEqual([...decoded.data.subarray(0, 4)], [0, 1, 0, 0]);
      const decodedFontSha256 = hash(decoded.data);
      assert.equal(decodedFontSha256, RECONSTRUCTED_SHA256);
      assert.ok(fontRanges.every(begin => spans.some(span => span[0] === begin)));
      assert.equal(new Set(spans.map(([begin]) => begin)).size, spans.length);
      const transferredBytes = spans.reduce((sum, [begin, end]) => sum + end - begin, 0);
      const stats = await doc._transport.messageHandler.sendWithPromise("GetBoundedPreviewStats", null);
      assert.ok(fixture.length > 25 * MIB && transferredBytes < 8 * CHUNK);
      assert.equal(stats.peakResidentBytes, transferredBytes);
      assert.equal(stats.peakInFlightRangeBytes, CHUNK);
      assert.equal(stats.pendingRangeBytes, 0);
      console.log(JSON.stringify({ manifestSha256: descriptor.overlay_sha256, documentBytes: fixture.length,
        text: TEXT, sourceFontSha256: FONT_SHA256, decodedFontSha256,
        decodedFontBytes: decoded.data.length, outlineSizes, spans, transferredBytes, stats }));
    } finally {
      await task.destroy();
    }
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

const verifyOnly = "--verify-embedded-font";
if (process.argv.includes(verifyOnly)) {
  await verifyEmbeddedFont();
} else {
  test("the staged worker repairs the embedded TrueType font and decodes its ToUnicode map", {
    timeout: 10000,
  }, async () => {
    if (typeof Math.sumPrecise === "function") {
      await verifyEmbeddedFont();
      return;
    }
    // Node 26 ships this native V8 feature behind a flag. PDF.js requires it
    // for TrueType repair. Run the verification directly in the child process.
    const { stdout, stderr } = await promisify(execFile)(process.execPath, ["--js-sum-precise",
      fileURLToPath(import.meta.url), verifyOnly], { timeout: 8000 });
    const receipt = stdout.split("\n").find(line => line.startsWith('{"manifestSha256":'));
    assert.ok(receipt, `${stdout}\n${stderr}`);
    console.log(receipt);
  });
}
