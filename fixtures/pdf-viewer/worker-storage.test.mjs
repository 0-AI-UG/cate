import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import { overlayWorkerStorage } from "./worker-storage-overlay.mjs";

const target = fileURLToPath(new URL("../../target/", import.meta.url));
const original = await readFile(process.env.CATE_PDF_WORKER_PIN ??
  join(target, "pdf-preview-398/pdf/assets/browser/pdf/build/pdf.worker.mjs"), "utf8");
const scratch = await mkdtemp(join(target, "pdf-worker-storage-"));
after(() => rm(scratch, { recursive: true, force: true }));
const workerPath = join(scratch, "pdf.worker.mjs");
await writeFile(workerPath, overlayWorkerStorage(original), { flag: "wx" });
const { Stream, ChunkedStream, MissingDataException, BoundedChunkLimitError } =
  await import(pathToFileURL(workerPath));

const filled = (length, value) => new Uint8Array(length).fill(value);
const missing = (begin, end) => error =>
  error instanceof MissingDataException && error.begin === begin && error.end === end;
const capped = (kind, limit) => error =>
  error instanceof BoundedChunkLimitError && error.kind === kind && error.limit === limit;
const bounded = (length, chunkSize, residentBytes, materializationBytes) =>
  new ChunkedStream(length, chunkSize, null, { residentBytes, materializationBytes });

test("the overlay pins its input and leaves default ChunkedStream behavior intact", () => {
  assert.throws(() => overlayWorkerStorage(original + "\n"), /differs from the pinned/);
  const stream = new ChunkedStream(16, 8, null);
  assert(stream instanceof ChunkedStream);
  assert.equal(stream.bytes.byteLength, 16);
  stream.onReceiveData(0, filled(8, 1).buffer);
  assert.throws(() => stream.makeSubStream(7, 2), missing(7, 9));
  stream.onReceiveData(8, filled(8, 2).buffer);
  const view = stream.makeSubStream(7, 2);
  const clone = view.clone();
  assert.deepEqual([...view.getBytes()], [1, 2]);
  assert.equal(clone.bytes.buffer, stream.bytes.buffer);
});

test("a boundary-straddling range keeps exact missing offsets and independent cursors", () => {
  const stream = bounded(24 * 1024 * 1024, 64, 128, 16);
  assert(stream instanceof Stream);
  assert.equal(stream.bytes, undefined);
  assert.equal(stream.residentBytes, 0);
  const lazyClone = stream.clone();
  assert.throws(() => lazyClone.getByte(), missing(0, 1));
  stream.onReceiveData(0, filled(64, 1).buffer);
  stream.pos = 63;
  assert.throws(() => stream.getBytes(2), missing(63, 65));
  assert.equal(stream.pos, 63);
  assert.throws(() => stream.makeSubStream(63, 2), missing(63, 65));
  stream.onReceiveData(64, filled(64, 2).buffer);
  const dict = { clone: () => ({ copied: true }) };
  const view = stream.makeSubStream(63, 2, dict);
  const clone = view.clone();
  assert.deepEqual([...view.peekBytes(2)], [1, 2]);
  assert.equal(view.pos, 63);
  assert.equal(view.getByte(), 1);
  assert.equal(clone.pos, 63);
  assert.deepEqual(clone.dict, { copied: true });
  assert.equal(stream.pos, 63);
  assert.equal(view.getByte(), 2);
  assert.equal(view.getByte(), -1);
  clone.reset();
  assert.deepEqual([...clone.getBytes()], [1, 2]);
  assert.equal(view.residentBytes, 128);
  assert.equal(lazyClone.getByte(), 1);
  assert.equal(stream.isDataLoaded, false);
  assert.equal(view.isDataLoaded, true);
  assert.deepEqual(view.getMissingChunks(), []);
  assert.deepEqual(view.getBaseStreams(), [view]);
  assert.equal(stream.numChunksLoaded, 2);
  assert.equal(stream.nextEmptyChunk(0), 2);
});

test("a rejected ingest keeps the existing chunks and resident accounting intact", () => {
  const stream = bounded(32, 8, 16, 8);
  stream.onReceiveData(0, filled(8, 9));
  assert.throws(() => stream.onReceiveData(8, filled(16, 7).buffer), capped("resident", 16));
  assert.equal(stream.residentBytes, 8);
  assert.deepEqual(stream.getMissingChunks(), [1, 2, 3]);
  assert.equal(stream.nextEmptyChunk(3), 3);
  assert.throws(() => stream.onReceiveData(8, 2 ** 30), /must be bytes/);
  const supplied = filled(8, 3);
  stream.onReceiveData(8, supplied);
  supplied[0] = 1;
  stream.onReceiveData(8, filled(8, 3));
  assert.throws(() => stream.onReceiveData(8, supplied), /conflicts/);
  assert.equal(stream.getByteRange(8, 9)[0], 3);
  assert.equal(stream.residentBytes, 16);
});

test("contiguous materializations have an independent cap and own their backing", () => {
  const stream = bounded(24, 8, 24, 4);
  assert.throws(() => stream.getBytes(5), capped("materialization", 4));
  assert.equal(stream.pos, 0);
  stream.onReceiveData(0, filled(8, 7));
  stream.onReceiveData(8, filled(8, 9));
  const bytes = stream.getByteRange(6, 10);
  assert.deepEqual([...bytes], [7, 7, 9, 9]);
  assert.equal(bytes.buffer.byteLength, 4);
  bytes.fill(0);
  structuredClone(bytes, { transfer: [bytes.buffer] });
  assert.equal(bytes.byteLength, 0);
  assert.deepEqual([...stream.getByteRange(6, 10)], [7, 7, 9, 9]);
  assert.equal(stream.residentBytes, 16);
  assert.throws(() => stream.getBytes(0), capped("materialization", 4));
  assert.equal(stream.pos, 0);
});

test("progressive prefix and aligned ranges share exact memory including a short final chunk", () => {
  const stream = bounded(19, 8, 19, 8);
  stream.onReceiveProgressiveData(filled(3, 1).buffer);
  assert.equal(stream.residentBytes, 8);
  assert.equal(stream.progressiveDataLength, 3);
  assert.equal(stream.hasChunk(0), false);
  assert.throws(() => stream.getByteRange(0, 4), missing(0, 4));
  stream.onReceiveData(8, filled(8, 1).buffer);
  stream.onReceiveProgressiveData(filled(13, 1));
  assert.equal(stream.residentBytes, 16);
  assert.equal(stream.progressiveDataLength, 16);
  assert.equal(stream.numChunksLoaded, 2);
  assert.throws(() => stream.onReceiveData(16, filled(2, 2)), /Unaligned/);
  stream.onReceiveData(16, filled(3, 2));
  stream.onReceiveProgressiveData(filled(3, 2));
  assert.equal(stream.residentBytes, 19);
  assert.equal(stream.progressiveDataLength, 19);
  assert.equal(stream.numChunksLoaded, 3);
  assert.equal(stream.isDataLoaded, true);
  assert.equal(stream.nextEmptyChunk(1), null);
  assert.deepEqual([...stream.getByteRange(15, 21)], [1, 2, 2, 2]);
});
