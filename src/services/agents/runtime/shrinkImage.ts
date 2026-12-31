// An image at the size a chat previews it (`agents.preview` with
// `maxPixels`), so a phone does not wait for a whole screenshot. Best effort:
// a small file, another format, or one that cannot be read goes as it is.

import { Worker } from 'node:worker_threads'
import type { AgentFilePreview } from '../contract'

/** Files up to this size are sent whole. */
const SMALL_BYTES = 150 * 1024
const TIMEOUT_MS = 15_000
const SHRINKS = new Set(['image/png', 'image/jpeg'])

/** Beside this file in the source, beside the daemon's bundle once built. */
const WORKER = new URL(import.meta.url.endsWith('.ts') ? './shrinkImage.worker.ts' : './shrinkImage.worker.mjs', import.meta.url)

function run(type: string, bytes: Buffer, maxPixels: number): Promise<{ type: string; bytes: Uint8Array } | null> {
  return new Promise((resolve) => {
    const worker = new Worker(WORKER, { workerData: { type, bytes, maxPixels } })
    const end = (result: { type: string; bytes: Uint8Array } | null) => {
      clearTimeout(timer)
      resolve(result)
      void worker.terminate()
    }
    const timer = setTimeout(() => end(null), TIMEOUT_MS)
    worker.once('message', end)
    worker.once('error', () => end(null))
    worker.once('exit', () => end(null))
  })
}

/** One at a time: a chat asks for all its images at once. */
let last: Promise<unknown> = Promise.resolve()

export async function shrinkImage(file: AgentFilePreview, maxPixels: number): Promise<AgentFilePreview> {
  if (!SHRINKS.has(file.type) || !(maxPixels > 0)) return file
  const bytes = Buffer.from(file.data, 'base64')
  if (bytes.length <= SMALL_BYTES) return file
  const own = last.then(() => run(file.type, bytes, maxPixels)).catch(() => null)
  last = own
  const small = await own
  return small && small.bytes.length < bytes.length
    ? { type: small.type, data: Buffer.from(small.bytes.buffer, small.bytes.byteOffset, small.bytes.byteLength).toString('base64') }
    : file
}
