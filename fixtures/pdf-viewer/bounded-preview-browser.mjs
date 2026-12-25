import * as pdfjs from "/build/pdf.mjs";
import { bootstrapPdfRange } from "/range-bootstrap.mjs";

const documentUrl = "https://pdf-baedd11abe82a5000ccd0eb1e5fd01ad.invalid/document.pdf";
const chunkSize = 64 * 1024;
const residentBytes = 8 * 1024 * 1024;
const materializationBytes = 4 * 1024 * 1024;
pdfjs.GlobalWorkerOptions.workerSrc = new URL("/range-worker.mjs", location.href).href;

function require(condition, message) {
  if (!condition) throw new Error(message);
}

async function characterize() {
  const ranges = [];
  const { loadingOptions } = await bootstrapPdfRange(pdfjs, {
    documentUrl,
    fetchRange: async (url, options) => {
      require(url === documentUrl, "unexpected capture URL");
      const response = await fetch("/document.pdf", options);
      const span = /^bytes=(\d+)-(\d+)$/u.exec(options.headers.Range);
      require(span && Number(span[2]) - Number(span[1]) + 1 <= chunkSize, "oversized or full request");
      ranges.push([Number(span[1]), Number(span[2]) + 1]);
      // In this fixture the real HTTP server is loopback. The browser host supplies the
      // admitted HTTPS URL directly when this transport runs in Cate.
      Object.defineProperty(response, "url", { value: url });
      return response;
    },
  });
  const total = loadingOptions.range.length;
  const task = pdfjs.getDocument({ ...loadingOptions, boundedPreview: { residentBytes, materializationBytes } });
  const diagnostics = new BroadcastChannel("cate-pdf-range-fixture");
  try {
    const pdf = await task.promise;
    require(task._worker?.port instanceof Worker, "expected a dedicated PDF.js worker");
    require(pdf.numPages === 2 && total > 24 * 1024 * 1024, "expected two large-document pages");
    const pixels = [];
    for (const [number, expected] of [[1, "218,47,105,255"], [2, "29,181,153,255"]]) {
      const page = await pdf.getPage(number);
      const viewport = page.getViewport({ scale: 1 });
      const canvas = document.createElement("canvas");
      canvas.width = viewport.width;
      canvas.height = viewport.height;
      await page.render({ canvas, viewport }).promise;
      const pixel = [...canvas.getContext("2d").getImageData(270, 360, 1, 1).data];
      require(String(pixel) === expected, `wrong page ${number} color: ${pixel}`);
      pixels.push(pixel);
    }
    const observed = new Promise(resolve => {
      diagnostics.addEventListener("message", event => resolve(event.data), { once: true });
    });
    diagnostics.postMessage("sample");
    const backing = await observed;
    require(backing.length === 0, "unexpected live worker backing larger than the resident budget");
    const stats = await pdf._transport.messageHandler.sendWithPromise("GetBoundedPreviewStats", null);
    require(stats.residentBytes > 0 && stats.residentBytes <= residentBytes, "invalid resident payload accounting");
    const transferredBytes = ranges.reduce((sum, [begin, end]) => sum + end - begin, 0);
    require(transferredBytes < 1024 * 1024, "renderer consumed too much of the unused document body");
    return { documentBytes: total, pixels, ranges, transferredBytes, stats, largeBackingAllocations: backing };
  } finally {
    diagnostics.close();
    await task.destroy();
  }
}

const verdict = await characterize().catch(error => ({ error: String(error.stack ?? error) }));
await fetch("/result", { method: "POST", body: JSON.stringify(verdict) });
