const CHUNK_BYTES = 64 * 1024;
const MAX_RANGE_BYTES = 1024 * 1024;
const MAX_DOCUMENT_BYTES = 1024 * 1024 * 1024;
const MAX_IN_FLIGHT_RANGES = 4;
const DOCUMENT_URL = /^https:\/\/pdf-[0-9a-f]{32}\.invalid\/document\.pdf$/u;

function validLength(length) {
  return Number.isSafeInteger(length) && length > CHUNK_BYTES && length <= MAX_DOCUMENT_BYTES;
}

async function readRange(fetchRange, url, expectedLength, begin, end, signal) {
  if (!Number.isSafeInteger(begin) || !Number.isSafeInteger(end) ||
      begin < 0 || end <= begin || end > (expectedLength ?? MAX_DOCUMENT_BYTES) ||
      end - begin > MAX_RANGE_BYTES) {
    throw new RangeError("Invalid PDF range");
  }
  signal.throwIfAborted();
  const size = end - begin;
  const response = await fetchRange(url, {
    method: "GET",
    headers: { Range: `bytes=${begin}-${end - 1}` },
    credentials: "omit",
    redirect: "error",
    signal,
  });
  const contentRange = response.headers.get("Content-Range");
  const match = /^bytes \d+-\d+\/([1-9]\d{0,9})$/u.exec(contentRange ?? "");
  const length = Number(match?.[1]);
  const encoding = response.headers.get("Content-Encoding");
  if (signal.aborted || response.status !== 206 || response.redirected || response.url !== url ||
      !validLength(length) || end > length ||
      (expectedLength !== undefined && expectedLength !== length) ||
      contentRange !== `bytes ${begin}-${end - 1}/${length}` ||
      response.headers.get("Content-Length") !== String(size) ||
      (encoding !== null && encoding !== "identity") || !response.body) {
    void response.body?.cancel().catch(() => {});
    signal.throwIfAborted();
    throw new Error("Invalid PDF range response");
  }

  const bytes = new Uint8Array(size);
  const reader = response.body.getReader();
  const cancel = () => { void reader.cancel(signal.reason).catch(() => {}); };
  signal.addEventListener("abort", cancel, { once: true });
  let used = 0;
  try {
    signal.throwIfAborted();
    while (true) {
      const { done, value } = await reader.read();
      signal.throwIfAborted();
      if (done) {
        if (used !== size) throw new Error("Truncated PDF range body");
        return { bytes, length };
      }
      if (value.byteLength > size - used) throw new Error("Oversized PDF range body");
      bytes.set(value, used);
      used += value.byteLength;
    }
  } catch (error) {
    cancel();
    throw error;
  } finally {
    signal.removeEventListener("abort", cancel);
    reader.releaseLock();
  }
}

// The caller supplies the exact admitted URL and optionally its capture length. Race PDF.js
// operations against failed, and destroy its loading task during teardown.
export async function bootstrapPdfRange(pdfjs, {
  documentUrl, length, signal, fetchRange = globalThis.fetch,
}) {
  if (typeof pdfjs?.PDFDataRangeTransport !== "function" ||
      typeof documentUrl !== "string" || !DOCUMENT_URL.test(documentUrl) ||
      new URL(documentUrl).href !== documentUrl ||
      (length !== undefined && !validLength(length))) {
    throw new TypeError("Invalid PDF range capture");
  }
  signal?.throwIfAborted();
  const controller = new AbortController();
  const { promise: failed, reject } = Promise.withResolvers();
  void failed.catch(() => {});

  function onCancel() {
    retire(signal.reason);
  }
  function retire(reason) {
    if (controller.signal.aborted) return;
    controller.abort(reason);
    signal?.removeEventListener("abort", onCancel);
    reject(controller.signal.reason);
  }
  signal?.addEventListener("abort", onCancel, { once: true });

  try {
    const { bytes: prefix, length: total } = await Promise.race([
      readRange(fetchRange, documentUrl, length, 0, CHUNK_BYTES, controller.signal),
      failed,
    ]);
    controller.signal.throwIfAborted();

    let inFlight = 0;
    class Transport extends pdfjs.PDFDataRangeTransport {
      async requestDataRange(begin, end) {
        if (controller.signal.aborted) {
          this.onDataRangeError?.(begin, controller.signal.reason);
          return;
        }
        if (inFlight === MAX_IN_FLIGHT_RANGES) {
          retire(new RangeError("Too many concurrent PDF ranges"));
          this.onDataRangeError?.(begin, controller.signal.reason);
          return;
        }
        inFlight += 1;
        try {
          const { bytes } = await readRange(fetchRange, documentUrl, total, begin, end, controller.signal);
          controller.signal.throwIfAborted();
          this.onDataRange(begin, bytes);
        } catch (error) {
          retire(error);
          this.onDataRangeError?.(begin, error);
        } finally {
          inFlight -= 1;
        }
      }
      abort() {
        retire();
      }
    }

    const range = new Transport(total, prefix, true);
    Object.defineProperty(range, "length", { value: total, writable: false, configurable: false });
    return {
      loadingOptions: {
        range,
        rangeChunkSize: CHUNK_BYTES,
        disableStream: true,
        disableAutoFetch: true,
      },
      failed,
    };
  } catch (error) {
    retire(error);
    throw error;
  }
}
