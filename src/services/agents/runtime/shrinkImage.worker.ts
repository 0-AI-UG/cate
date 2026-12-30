// Makes one image smaller for a chat's preview, in a thread of its own:
// decoding a large screenshot takes long enough to hold up every terminal.
// Run by `shrinkImage`; answers null when the image is best sent as it is.

import { parentPort, workerData } from 'node:worker_threads'
import jpeg from 'jpeg-js'
import { PNG } from 'pngjs'

/** Larger ones are not decoded: four bytes each. */
const MAX_MEGAPIXELS = 50
const QUALITY = 80

interface Pixels { width: number; height: number; data: Uint8Array; exifBuffer?: Uint8Array }

function decode(type: string, bytes: Buffer): Pixels | null {
  if (type === 'image/jpeg') return jpeg.decode(bytes, { useTArray: true, maxResolutionInMP: MAX_MEGAPIXELS })
  // The header says the size before anything is unpacked.
  if (bytes.length < 24 || bytes.readUInt32BE(16) * bytes.readUInt32BE(20) > MAX_MEGAPIXELS * 1_000_000) return null
  return PNG.sync.read(bytes)
}

/** Each new pixel is the average of those it covers, by their opacity. */
function scale(from: Pixels, width: number, height: number): { data: Buffer; opaque: boolean } {
  const data = Buffer.alloc(width * height * 4)
  let opaque = true
  for (let y = 0; y < height; y++) {
    const top = Math.floor(y * from.height / height)
    const bottom = Math.max(top + 1, Math.floor((y + 1) * from.height / height))
    for (let x = 0; x < width; x++) {
      const left = Math.floor(x * from.width / width)
      const right = Math.max(left + 1, Math.floor((x + 1) * from.width / width))
      let r = 0, g = 0, b = 0, a = 0
      for (let row = top; row < bottom; row++) {
        for (let at = (row * from.width + left) * 4, end = at + (right - left) * 4; at < end; at += 4) {
          const alpha = from.data[at + 3]
          r += from.data[at] * alpha
          g += from.data[at + 1] * alpha
          b += from.data[at + 2] * alpha
          a += alpha
        }
      }
      const at = (y * width + x) * 4
      const alpha = Math.round(a / ((right - left) * (bottom - top)))
      if (alpha < 255) opaque = false
      if (a > 0) {
        data[at] = Math.round(r / a)
        data[at + 1] = Math.round(g / a)
        data[at + 2] = Math.round(b / a)
      }
      data[at + 3] = alpha
    }
  }
  return { data, opaque }
}

function shrink(type: string, bytes: Buffer, maxPixels: number): { type: string; bytes: Uint8Array } | null {
  const image = decode(type, bytes)
  const by = image && maxPixels / Math.max(image.width, image.height)
  if (!by || by >= 1) return null
  const width = Math.max(1, Math.round(image.width * by))
  const height = Math.max(1, Math.round(image.height * by))
  const { data, opaque } = scale(image, width, height)
  if (!opaque) {
    const png = new PNG({ width, height })
    png.data = data
    return { type: 'image/png', bytes: PNG.sync.write(png) }
  }
  // A photo's EXIF says which way up it is.
  const small = { width, height, data, ...(image.exifBuffer ? { exifBuffer: image.exifBuffer } : {}) }
  return { type: 'image/jpeg', bytes: jpeg.encode(small, QUALITY).data }
}

const { type, bytes, maxPixels } = workerData as { type: string; bytes: Uint8Array; maxPixels: number }
parentPort!.postMessage(shrink(type, Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength), maxPixels))
