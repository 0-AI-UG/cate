import { LARGE_DOCUMENT_PAGE_COLORS } from "/large-document-fixture.mjs";

async function pagePixel(app, pageNumber) {
  app.pdfViewer.currentPageNumber = pageNumber;
  const deadline = performance.now() + 10000;
  while (performance.now() < deadline) {
    const view = app.pdfViewer.getPageView(pageNumber - 1);
    const canvas = view?.div.querySelector("canvas");
    if (view?.renderingState === 3 && canvas?.width && canvas.height) {
      const pixel = [...canvas.getContext("2d").getImageData(canvas.width >> 1, canvas.height >> 1, 1, 1).data];
      const color = [...LARGE_DOCUMENT_PAGE_COLORS[pageNumber - 1], 255];
      if (pixel.every((channel, index) => Math.abs(channel - color[index]) <= 1)) return pixel;
      throw new Error(`unexpected PDF page ${pageNumber} color: ${pixel}`);
    }
    await new Promise(resolve => requestAnimationFrame(resolve));
  }
  throw new Error(`timed out waiting for PDF page ${pageNumber}`);
}

async function characterize() {
  const deadline = performance.now() + 10000;
  let app;
  while (performance.now() < deadline) {
    app = globalThis.PDFViewerApplication;
    if (app?.pdfDocument) break;
    await new Promise(resolve => requestAnimationFrame(resolve));
  }
  if (!app?.pdfDocument || !app._cateRangeSession?.length ||
      !(app.pdfLoadingTask._worker?.port instanceof Worker) || app.pdfDocument.numPages !== 2) {
    throw new Error("the pinned viewer did not open the bounded document in a dedicated worker");
  }
  const length = app._cateRangeSession.length;
  const pixels = [];
  try {
    pixels.push(await pagePixel(app, 1));
    pixels.push(await pagePixel(app, 2));
    const stats = await app.pdfDocument._transport.messageHandler.sendWithPromise("GetBoundedPreviewStats", null);
    if (stats.residentBytes <= 0 || stats.residentBytes > 8 * 1024 * 1024 || stats.peakInFlightRangeBytes > 65536) {
      throw new Error(`bounded viewer exceeded the raw byte budget: ${JSON.stringify(stats)}`);
    }
    const session = app._cateRangeSession;
    await app.close();
    if (!session.signal.aborted || app.pdfDocument) throw new Error("viewer close did not retire the capture");
    return { documentBytes: length, pixels, stats, closed: true };
  } finally {
    if (app.pdfDocument) await app.close();
  }
}

const verdict = await characterize().catch(error => ({ error: String(error.stack ?? error) }));
await fetch("/result", { method: "POST", body: JSON.stringify(verdict) });
