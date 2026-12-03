import { createHash } from "node:crypto";

const CLIENT_SHA256 = "f1ee2b86d34109a9d3475b23f26882e1c8df38e051a74e4f1e8fd72c9a51885a";

function replaceOnce(source, anchor, replacement) {
  const start = source.indexOf(anchor);
  if (start < 0 || source.indexOf(anchor, start + anchor.length) >= 0) {
    throw new Error("Pinned PDF.js client control point differs");
  }
  return source.slice(0, start) + replacement + source.slice(start + anchor.length);
}

export function overlayBoundedClient(source) {
  if (createHash("sha256").update(source).digest("hex") !== CLIENT_SHA256) {
    throw new Error("PDF.js client differs from the pinned 6.5.438 artifact");
  }
  const docParams = '  const docParams = {\n    docId,\n    apiVersion: "6.5.438",';
  const createWorker = "  if (!worker) {";
  source = replaceOnce(source, createWorker, `  if (src.boundedPreview !== undefined &&
      (!rangeTransport || data || disableRange || !disableStream ||
       !disableAutoFetch || rangeChunkSize !== 65536)) {
    throw new Error("Bounded PDF preview requires exact range-only input");
  }
${createWorker}`);
  source = replaceOnce(source, docParams, `${docParams}
    boundedPreview: src.boundedPreview,`);
  const loadingParams = "    loadingParams: {\n      disableAutoFetch,";
  source = replaceOnce(source, loadingParams, `${loadingParams}
      boundedPreview: src.boundedPreview !== undefined,`);
  const downloadInfo = "    return this._transport.downloadInfoCapability.promise;";
  source = replaceOnce(source, downloadInfo, `    if (this._transport.loadingParams.boundedPreview) {
      return Promise.reject(new Error("Full document download is unavailable in bounded PDF preview"));
    }
${downloadInfo}`);
  const operatorListError = "        if (intentState.operatorList) {\n          intentState.operatorList.lastChunk = true;";
  source = replaceOnce(source, operatorListError, `        if (this._transport.loadingParams.boundedPreview) {
          intentState.boundedFailure = reason;
          intentState.operatorList.lastChunk = true;
          if (intentState.opListReadCapability) {
            intentState.opListReadCapability.reject(reason);
            intentState.renderTasks.clear();
          } else {
            intentState.displayReadyCapability.reject(reason);
            for (const task of intentState.renderTasks) {
              if (task.graphicsReady) task.cancel(reason);
            }
          }
          this.#tryCleanup();
          return;
        }
${operatorListError}`);
  const renderStart = "      if (this.destroyed) {\n        complete();";
  source = replaceOnce(source, renderStart, `      if (intentState.boundedFailure) throw intentState.boundedFailure;
${renderStart}`);
  const renderReady = "      internalRenderTask.operatorListChanged();\n    }).catch(complete);";
  source = replaceOnce(source, renderReady, `      if (intentState.boundedFailure) {
        if (!internalRenderTask.cancelled) internalRenderTask.cancel(intentState.boundedFailure);
        return;
      }
${renderReady}`);
  const progressiveDone = '        case "progressiveDone":\n          this._fullReader?.progressiveDone();';
  source = replaceOnce(source, progressiveDone, `        case "rangeError":
          this._rangeReaders.keys().find(reader => reader._begin === args.begin)?._fail(args.reason);
          break;
${progressiveDone}`);
  const rangeReader = "class PDFDataTransportStreamRangeReader extends BasePDFStreamRangeReader {";
  source = replaceOnce(source, rangeReader, `${rangeReader}
  #failure = null;
  _fail(error) {
    if (this._done) {
      return;
    }
    this._done = true;
    this.#failure = error;
    for (const request of this._requests.splice(0)) {
      request.reject(error);
    }
    this.onDone?.();
  }`);
  const rangeRead = "  async read() {\n    if (this._queuedChunk) {\n      const chunk = this._queuedChunk;";
  source = replaceOnce(source, rangeRead, `  async read() {
    if (this.#failure) {
      throw this.#failure;
    }
    if (this._queuedChunk) {
      const chunk = this._queuedChunk;`);
  const rangeProgress = "  onDataProgressiveRead(chunk) {\n    this.#capability.promise.then(() => {";
  return replaceOnce(source, rangeProgress, `  onDataRangeError(begin, reason) {
    this.#listener({ type: "rangeError", begin, reason });
  }
${rangeProgress}`);
}
