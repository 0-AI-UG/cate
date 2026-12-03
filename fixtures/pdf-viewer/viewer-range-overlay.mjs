import { bootstrapPdfRange } from "./range-bootstrap.mjs";

const viewerSha256 = "adbd6cf3f8991da567934e1e955539e69846707c0de4dc88415890ddf6c6bde2";
const boundedPreview = Object.freeze({
  residentBytes: 8 * 1024 * 1024,
  materializationBytes: 4 * 1024 * 1024,
});

export function viewerRangeDocument(location) {
  if (location.pathname !== "/web/viewer.html" ||
      location.search !== "?file=/document.pdf&catePreview=large" ||
      !/^https:\/\/pdf-[0-9a-f]{32}\.invalid$/u.test(location.origin)) {
    return null;
  }
  return new URL("/document.pdf", location.origin).href;
}

export function beginViewerRange(viewer, pdfjs, documentUrl, page, fetchRange) {
  const controller = new AbortController();
  const { signal } = controller;
  const session = {
    signal,
    length: null,
    retire() {
      controller.abort();
    },
    async fail(reason) {
      if (signal.aborted || viewer._cateRangeSession !== session) return;
      viewer.loadingBar?.hide();
      try {
        await viewer.close();
      } finally {
        if (!viewer._cateRangeSession) {
          const key = "pdfjs-loading-error";
          const alert = viewer.appConfig.viewerAlert;
          const message = alert ? await viewer.l10n.get(key) : null;
          if (!viewer._cateRangeSession) {
            if (alert) {
              alert.textContent = message;
              alert.classList.remove("visuallyHidden");
            }
            await viewer._documentError(key, { message: reason.message });
          }
        }
      }
    },
    options: null,
  };
  page.addEventListener("pagehide", () => {
    void viewer.close().catch(console.error);
  }, { once: true, signal });
  session.options = bootstrapPdfRange(pdfjs, { documentUrl, signal, fetchRange }).then(result => {
    signal.throwIfAborted();
    session.length = result.loadingOptions.range.length;
    void result.failed.catch(reason => session.fail(reason)).catch(console.error);
    return { ...result.loadingOptions, disableRange: false, boundedPreview };
  });
  return session;
}

// The native candidate stages this module and range-bootstrap.mjs beside the
// transformed web/viewer.mjs. Verify the staged default before modifying it.
export async function applyViewerRangeOverlay(source, {
  outlineFonts = false,
  blockAttachmentContent = false,
} = {}) {
  const { createHash } = await import("node:crypto");
  if (createHash("sha256").update(source).digest("hex") !== viewerSha256) {
    throw new Error("Unexpected pinned PDF.js viewer");
  }
  function replace(before, after) {
    const at = source.indexOf(before);
    if (at < 0 || at !== source.lastIndexOf(before)) {
      throw new Error(`Expected one PDF.js viewer anchor: ${before}`);
    }
    source = source.slice(0, at) + after + source.slice(at + before.length);
  }
  const guard = "\n    if (cateRangeDocument) return;";
  if (blockAttachmentContent) {
    const signature = "  async getAttachmentContent(id) {";
    replace(signature, signature + "\n    if (cateRangeDocument) return null;");
  }
  for (const method of [
    "async download()", "async save()", "async downloadOrSave()", "beforePrint()",
    "async triggerPrinting()", "onPagesEdited(data)",
  ]) {
    replace(`  ${method} {`, `  ${method} {${guard}`);
  }
  for (const method of ["onSavePages", "onSaveAndLoad"]) {
    const signature = `  async ${method}({\n    data: {\n      pageInfos,\n      copyLevels\n    }\n  }) {`;
    replace(signature, signature + guard);
  }
  for (const handler of ["onFileInputChange", "onOpenFile"]) {
    const signature = `  var ${handler} = function (evt) {`;
    replace(signature, signature + guard);
  }
  replace("    if (!this.supportsPrinting) {\n      togglePrintingButtons(false);",
    "    if (cateRangeDocument || !this.supportsPrinting) {\n      togglePrintingButtons(false);");
  replace("    if (file) {\n      this.open({\n        url: file\n      });", `    if (cateRangeDocument) {
      appConfig.toolbar?.download?.classList.add("hidden");
      appConfig.secondaryToolbar?.downloadButton?.classList.add("hidden");
      appConfig.secondaryToolbar?.openFileButton?.classList.add("hidden");
      void this.open({ url: cateRangeDocument }).catch(console.error);
    } else if (file) {
      this.open({
        url: file
      });`);
  replace("  async close() {\n    this._unblockDocumentLoadEvent();", `  async close() {
    const rangeSession = this._cateRangeSession;
    this._cateRangeSession = null;
    rangeSession?.retire();
    this._unblockDocumentLoadEvent();`);
  replace("  async open(args) {\n    if (this.pdfLoadingTask) {", `  async open(args) {
    if (cateRangeDocument && args.url !== cateRangeDocument) return;
    if (this.pdfLoadingTask || this._cateRangeSession) {`);
  replace(`    const loadingTask = getDocument({
      ...apiParams,
      ...args
    });`, `    let rangeSession;
    let loadingTask;
    if (cateRangeDocument) {
      rangeSession = this._cateRangeSession = beginViewerRange(
        this, { PDFDataRangeTransport }, cateRangeDocument, window
      );
      try {
        const options = await rangeSession.options;
        rangeSession.signal.throwIfAborted();
        loadingTask = getDocument({ ...apiParams, ...options${outlineFonts ? ", disableFontFace: true" : ""} });
      } catch (reason) {
        return rangeSession.fail(reason);
      }
    } else {
      loadingTask = getDocument({
        ...apiParams,
        ...args
      });
    }`);
  replace("    return loadingTask.promise.then(pdfDocument => {\n      this.load(pdfDocument);\n    }, reason => {",
    `    return loadingTask.promise.then(pdfDocument => {
      if (!rangeSession?.signal.aborted) this.load(pdfDocument);
    }, reason => {
      if (rangeSession) return rangeSession.fail(reason);`);
  replace(`    pdfDocument.getDownloadInfo().then(({
      length
    }) => {
      this._contentLength = length;
      this.loadingBar?.hide();
      firstPagePromise.then(() => {
        this.eventBus.dispatch("documentloaded", {
          source: this
        });
      });
    });`, `    if (this._cateRangeSession) {
      this._contentLength = this._cateRangeSession.length;
      this.loadingBar?.hide();
    } else {
      pdfDocument.getDownloadInfo().then(({
        length
      }) => {
        this._contentLength = length;
        this.loadingBar?.hide();
        firstPagePromise.then(() => {
          this.eventBus.dispatch("documentloaded", {
            source: this
          });
        });
      });
    }`);
  replace("    this.#updateUI();\n    const {\n      length\n    } = await this.pdfDocument.getDownloadInfo();",
    "    this.#updateUI();" + guard + "\n    const {\n      length\n    } = await this.pdfDocument.getDownloadInfo();");
  replace("  _maybeInitSignatureProperties(pdfDocument) {", "  _maybeInitSignatureProperties(pdfDocument) {" +
    "\n    if (cateRangeDocument) return false;");
  replace("function webViewerLoad() {", `import { beginViewerRange, viewerRangeDocument } from "./viewer-range-overlay.mjs";
const cateRangeDocument = viewerRangeDocument(document.location);
function webViewerLoad() {`);
  return source;
}
