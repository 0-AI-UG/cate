import { overlayWorkerStorage } from "./worker-storage-overlay.mjs";

function replace(source, anchor, replacement) {
  const offset = source.indexOf(anchor);
  if (offset < 0 || source.indexOf(anchor, offset + anchor.length) !== -1) {
    throw new Error(`Pinned PDF.js manager anchor differs: ${anchor}`);
  }
  return source.slice(0, offset) + replacement + source.slice(offset + anchor.length);
}

const boundedRequests = `  #boundedPending;
  #boundedReservedBytes = 0;
  #boundedTail;
  #boundedPeakInFlight = 0;
  #boundedRangeRequests = 0;

  boundedPreviewStats() {
    return {
      residentBytes: this.stream.residentBytes,
      peakResidentBytes: this.stream.residentBytes,
      pendingRangeBytes: this.#boundedReservedBytes,
      peakInFlightRangeBytes: this.#boundedPeakInFlight,
      rangeRequests: this.#boundedRangeRequests,
    };
  }

  async #readBoundedChunk(index, size) {
    if (this.#abortReason) throw this.#abortReason;
    const begin = index * this.chunkSize;
    this.#boundedRangeRequests++;
    this.#boundedPeakInFlight = Math.max(this.#boundedPeakInFlight, size);
    const reader = this.pdfStream.getRangeReader(begin, begin + size);
    if (!reader) throw new Error("Missing PDF range reader");
    try {
      const result = await reader.read();
      if (result.done || result.value?.byteLength !== size || !(await reader.read()).done) {
        throw new Error("Unexpected PDF range byte count");
      }
      if (this.#abortReason) throw this.#abortReason;
      this.onReceiveData({ begin, chunk: result.value });
    } catch (error) {
      reader.cancel(error);
      throw error;
    } finally {
      this.pdfStream._rangeReaders.delete(reader);
    }
  }

  async #requestBoundedRanges(ranges) {
    if (this.#abortReason) throw this.#abortReason;
    const waiting = new Set();
    const planned = new Map();
    let retained = this.stream.residentBytes + this.#boundedReservedBytes;
    try {
      for (const { begin, end } of ranges) {
        if (!Number.isSafeInteger(begin) || !Number.isSafeInteger(end) || begin < 0 || end < begin || begin > this.length) {
          throw new RangeError("Invalid bounded PDF range");
        }
        if (begin === end) continue;
        for (let index = this.getBeginChunk(begin); index < this.getEndChunk(Math.min(end, this.length)); index++) {
          if (this.stream.hasChunk(index) || planned.has(index)) continue;
          const pending = this.#boundedPending.get(index);
          if (pending) {
            waiting.add(pending);
            continue;
          }
          const size = Math.min(this.chunkSize, this.length - index * this.chunkSize);
          retained += size;
          if (retained > this.boundedPreview.residentBytes) {
            throw new BoundedChunkLimitError("resident", this.boundedPreview.residentBytes);
          }
          planned.set(index, size);
        }
      }
    } catch (error) {
      this.abort(error);
      throw error;
    }
    for (const [index, size] of planned) {
      this.#boundedReservedBytes += size;
      const request = this.#boundedTail.then(() => this.#readBoundedChunk(index, size)).catch(reason => {
        if (!this.#abortReason) this.abort(reason instanceof Error ? reason : new Error(String(reason)));
        throw this.#abortReason;
      }).finally(() => {
        this.#boundedPending.delete(index);
        this.#boundedReservedBytes -= size;
      });
      this.#boundedTail = request.catch(() => {});
      this.#boundedPending.set(index, request);
      waiting.add(request);
    }
    await Promise.all(waiting);
  }
`;

export function overlayWorkerManager(originalSource, { blockAttachmentContent = false } = {}) {
  let source = overlayWorkerStorage(originalSource);
  const edit = (anchor, replacement) => { source = replace(source, anchor, replacement); };
  edit("class ChunkedStreamManager {\n", "class ChunkedStreamManager {\n" + boundedRequests);
  edit("    this.stream = new ChunkedStream(this.length, this.chunkSize, this);", `    this.boundedPreview = args.boundedPreview;
    this.stream = new ChunkedStream(this.length, this.chunkSize, this, this.boundedPreview);
    if (this.boundedPreview) {
      this.#boundedPending = new Map();
      this.#boundedTail = Promise.resolve();
      this.#loadedStreamCapability.promise.catch(() => {});
    }`);
  edit("  requestAllChunks(noFetch = false) {\n", `  requestAllChunks(noFetch = false) {
    if (this.boundedPreview) return Promise.reject(new Error("Full document reads are unavailable in bounded PDF preview"));
`);
  edit("  requestRange(begin, end) {\n    end = Math.min(end, this.length);", `  requestRange(begin, end) {
    if (this.boundedPreview) return this.#requestBoundedRanges([{ begin, end }]);
    end = Math.min(end, this.length);`);
  edit("  requestRanges(ranges = []) {\n", `  requestRanges(ranges = []) {
    if (this.boundedPreview) return this.#requestBoundedRanges(ranges);
`);
  edit("    this.streamManager = new ChunkedStreamManager(args.source, {", `    this.boundedPreview = args.boundedPreview;
    this.streamManager = new ChunkedStreamManager(args.source, {
      boundedPreview: this.boundedPreview,`);
  edit('        const uint8array = stream.buffer ? new Uint8Array(stream.buffer.buffer, 0, stream.bufferLength) : new Uint8Array(stream.bytes.buffer, stream.start, stream.end - stream.start);', `        const uint8array = stream instanceof BoundedChunkedStream ? stream.getByteRange(stream.start, stream.end)
          : stream.buffer ? new Uint8Array(stream.buffer.buffer, 0, stream.bufferLength) : new Uint8Array(stream.bytes.buffer, stream.start, stream.end - stream.start);`);
  edit('            warn(`ObjectLoader.#walk - requesting all data: "\${ex}".`);', `            if (this.xref.stream.manager?.boundedPreview) throw ex;
            warn(\`ObjectLoader.#walk - requesting all data: "\${ex}".\`);`);
  edit(`      while (!found && pos > 0) {
        pos -= step - startXRefLength;
        if (pos < 0) {
          pos = 0;
        }`, `      const lower = this.pdfManager.boundedPreview ? Math.max(0, stream.end - 65536) : 0;
      while (!found && pos > lower) {
        pos = Math.max(lower, pos - (step - startXRefLength));`);
  edit("    async function getPdfManager({\n      data,", "    async function getPdfManager({\n      data,\n      boundedPreview,");
  edit("  static createDocumentHandler(docParams, port) {\n", `  static createDocumentHandler(docParams, port) {
    const boundedMode = docParams.boundedPreview !== undefined;
`);
  edit(`      if (data) {
        pdfManagerArgs.source = data;
        return new LocalPdfManager(pdfManagerArgs);
      }
      const pdfStream = new PDFWorkerStream({`, `      if (boundedPreview !== undefined) {
        const { residentBytes, materializationBytes } = boundedPreview ?? {};
        if (data || disableAutoFetch !== true || rangeChunkSize !== 65536 ||
            !Number.isSafeInteger(residentBytes) || residentBytes < 65536 || residentBytes > 8 * 1024 * 1024 ||
            !Number.isSafeInteger(materializationBytes) || materializationBytes < 1 || materializationBytes > 4 * 1024 * 1024) {
          throw new Error("Invalid bounded PDF preview options");
        }
        const pdfStream = new PDFWorkerStream({ msgHandler: handler });
        const reader = pdfStream.getFullReader();
        cancelXHRs = reason => pdfStream.cancelAllRequests(reason);
        try {
          await reader.headersReady;
          ensureNotTerminated();
          const length = reader.contentLength;
          if (!reader.isRangeSupported || reader.isStreamingSupported ||
              !Number.isSafeInteger(length) || length <= rangeChunkSize || length > 1024 * 1024 * 1024) {
            throw new Error("Bounded PDF preview requires an exact range-only source");
          }
          const prefix = await reader.read();
          if (prefix.done || prefix.value?.byteLength !== rangeChunkSize || !(await reader.read()).done) {
            throw new Error("Invalid bounded PDF prefix");
          }
          ensureNotTerminated();
          const manager = new NetworkPdfManager({
            ...pdfManagerArgs, source: pdfStream, length, boundedPreview,
            evaluatorOptions: { ...evaluatorOptions, ignoreErrors: false },
          });
          manager.sendProgressiveData(prefix.value);
          cancelXHRs = null;
          return manager;
        } catch (error) {
          cancelXHRs?.(error);
          cancelXHRs = null;
          throw error;
        }
      }
      if (data) {
        pdfManagerArgs.source = data;
        return new LocalPdfManager(pdfManagerArgs);
      }
      const pdfStream = new PDFWorkerStream({`);
  edit("          pdfManager.requestLoadedStream().then(function () {", `          if (pdfManager.boundedPreview) {
            onFailure(new InvalidPDFException("Cross-reference recovery is unavailable in bounded PDF preview"));
            return;
          }
          pdfManager.requestLoadedStream().then(function () {`);
  edit("      function onSuccess(doc) {\n        ensureNotTerminated();", `      function onSuccess(doc) {
        if (boundedMode && terminated) return;
        ensureNotTerminated();`);
  edit(`          getPassword(ex).then(password => {
            pdfManager.updatePassword(password);`, `          getPassword(ex).then(password => {
            if (boundedMode && terminated) return;
            pdfManager.updatePassword(password);`);
  edit('          }).catch(() => {\n            handler.send("DocException", ex);', `          }).catch(() => {
            if (boundedMode && terminated) return;
            handler.send("DocException", ex);`);
  edit(`      function pdfManagerReady() {
        ensureNotTerminated();
        loadDocument(false).then(onSuccess, function (reason) {
          ensureNotTerminated();`, `      function pdfManagerReady() {
        if (boundedMode && terminated) return;
        ensureNotTerminated();
        loadDocument(false).then(onSuccess, function (reason) {
          if (boundedMode && terminated) return;
          ensureNotTerminated();`);
  edit(`          newPdfManager.terminate(new AbortException("Worker was terminated."));
          throw new Error("Worker was terminated");`, `          newPdfManager.terminate(new AbortException("Worker was terminated."));
          if (boundedMode) return;
          throw new Error("Worker was terminated");`);
  edit(`        pdfManager.requestLoadedStream(true).then(stream => {
          handler.send("DataLoaded", {
            length: stream.bytes.byteLength
          });
        }, () => {});`, `        if (!pdfManager.boundedPreview) {
          pdfManager.requestLoadedStream(true).then(stream => {
            handler.send("DataLoaded", {
              length: stream.bytes.byteLength
            });
          }, () => {});
        }`);
  edit('    handler.on("GetData", async function () {', `    handler.on("GetBoundedPreviewStats", function () {
      if (!pdfManager?.boundedPreview) throw new Error("Bounded PDF preview is not active");
      return pdfManager.streamManager.boundedPreviewStats();
    });
    function requireFullDocumentOperation() {
      if (pdfManager.boundedPreview) throw new Error("This operation is unavailable in bounded PDF preview");
    }
    handler.on("GetData", async function () {
      requireFullDocumentOperation();`);
  for (const anchor of [
    '    handler.on("GetSignatures", function () {',
    '    handler.on("GetSignatureData", function (id) {',
    `    handler.on("ExtractPages", async function ({
      pageInfos,
      annotationStorage
    }) {`,
    `    handler.on("SaveDocument", async function ({
      isPureXfa,
      numPages,
      annotationStorage,
      supportsPrintToPDF,
      filename
    }) {`,
  ]) {
    edit(anchor, anchor + "\n      requireFullDocumentOperation();");
  }
  if (blockAttachmentContent) {
    const anchor = '    handler.on("GetAttachmentContent", async function (id) {';
    edit(anchor, anchor + "\n      requireFullDocumentOperation();");
  }
  for (const nextHandler of ["GetTextContent", "GetStructTree"]) {
    edit(`        });
      });
    });
    handler.on("${nextHandler}"`, `        });
      }, reason => {
        if (!boundedMode) throw reason;
        if (!terminated) sink.error(reason);
      });
    });
    handler.on("${nextHandler}"`);
  }
  return source;
}
