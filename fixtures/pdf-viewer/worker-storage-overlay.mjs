import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";

const WORKER_SHA256 = "43710009ea26bfbcb615524946e46e3aaf8ad927514f5e465e8ff6d18044ffe9";
const implementation = readFileSync(new URL("worker-storage-bounded.js", import.meta.url), "utf8");

function splice(source, anchor, replacement) {
  const start = source.indexOf(anchor);
  if (start < 0 || source.indexOf(anchor, start + anchor.length) >= 0) {
    throw new Error(`Pinned PDF.js worker anchor differs: ${anchor}`);
  }
  return source.slice(0, start) + replacement + source.slice(start + anchor.length);
}

// The fourth argument is fixture-only until the worker manager opts in.
export function overlayWorkerStorage(source) {
  if (createHash("sha256").update(source).digest("hex") !== WORKER_SHA256) {
    throw new Error("PDF.js worker differs from the pinned 6.5.438 artifact");
  }
  const constructor = `  constructor(length, chunkSize, manager) {
    super(new Uint8Array(length), 0, length, null);`;
  source = splice(source, constructor, `  constructor(length, chunkSize, manager, storageLimits) {
    if (storageLimits !== undefined) {
      return new BoundedChunkedStream(length, chunkSize, manager, storageLimits);
    }
    super(new Uint8Array(length), 0, length, null);`);
  const manager = "class ChunkedStreamManager {";
  source = splice(source, manager, `${implementation}\n${manager}`);
  return splice(source, "export { WorkerMessageHandler };", `export {
  WorkerMessageHandler, Stream, ChunkedStream, MissingDataException, BoundedChunkLimitError,
};`);
}
