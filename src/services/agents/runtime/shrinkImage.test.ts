import jpeg from 'jpeg-js'
import { PNG } from 'pngjs'
import { expect, it } from 'vitest'
import { shrinkImage } from './shrinkImage'

/** Noise, which does not compress: over the size that is sent whole. */
function pixels(width: number, height: number, alpha: number): Buffer {
  const data = Buffer.alloc(width * height * 4)
  let seed = 1
  for (let i = 0; i < data.length; i++) {
    seed = (seed * 1103515245 + 12345) & 0x7fffffff
    data[i] = i % 4 === 3 ? alpha : seed >> 16
  }
  return data
}
const png = (width: number, height: number, alpha = 255) => {
  const image = new PNG({ width, height })
  image.data = pixels(width, height, alpha)
  return { type: 'image/png', data: PNG.sync.write(image).toString('base64') }
}
const bytes = ({ data }: { data: string }) => Buffer.from(data, 'base64')

it('sends a large screenshot as a small JPEG of the same shape', async () => {
  const large = png(1200, 600)
  const small = await shrinkImage(large, 300)
  expect(small.type).toBe('image/jpeg')
  expect(jpeg.decode(bytes(small))).toMatchObject({ width: 300, height: 150 })
  expect(small.data.length).toBeLessThan(large.data.length / 10)
})

it('keeps an image that shows what is behind it see-through', async () => {
  const small = await shrinkImage(png(800, 800, 128), 200)
  expect(small.type).toBe('image/png')
  const image = PNG.sync.read(bytes(small))
  expect([image.width, image.height, image.data[3]]).toEqual([200, 200, 128])
})

it('keeps which way up a photo is', async () => {
  const exifBuffer = Buffer.from('Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0', 'latin1')
  const photo = { width: 1000, height: 800, data: pixels(1000, 800, 255), exifBuffer }
  const small = await shrinkImage({ type: 'image/jpeg', data: Buffer.from(jpeg.encode(photo, 90).data).toString('base64') }, 200)
  const image = jpeg.decode(bytes(small))
  expect([image.width, image.height]).toEqual([200, 160])
  expect(bytes(small).includes(exifBuffer)).toBe(true)
})

it('sends whole what is small, of another format, damaged, or no larger than asked', async () => {
  const noise = Buffer.alloc(200_000, 7).toString('base64')
  for (const file of [png(20, 20), { type: 'image/webp', data: noise }, { type: 'image/png', data: noise }, { type: 'image/jpeg', data: noise }]) {
    expect(await shrinkImage(file, 10)).toBe(file)
  }
  const fits = png(400, 400)
  expect(await shrinkImage(fits, 400)).toBe(fits)
})
