import { promises as fs } from 'node:fs'
import path from 'node:path'
import { afterEach, beforeEach, expect, it } from 'vitest'
import { makeWorkspace } from '../testing.test-helpers'

let ws: Awaited<ReturnType<typeof makeWorkspace>>
beforeEach(async () => { ws = await makeWorkspace() })
afterEach(() => ws.dispose())

it('leaves a file of the workspace where it is', async () => {
  const file = path.join(ws.root, 'shot.png')
  await fs.writeFile(file, 'png')
  expect(await ws.files.readable(file)).toBe(file)
})

it('gives clients a copy of one outside, whole and once, and a new one when it changed', async () => {
  const outside = path.join(ws.base, 'scratch', 'shot.png')
  await fs.mkdir(path.dirname(outside))
  await fs.writeFile(outside, Buffer.alloc(3 * 1024 * 1024, 7))
  const { fs: client } = await ws.connect()
  await expect(client.readBinary(outside)).rejects.toThrow('outside the workspace')

  const copy = await ws.files.readable(outside)
  expect(path.dirname(copy)).toBe(path.join(ws.root, '.cate', 'tmp'))
  expect(path.basename(copy)).toBe('shot.png')
  expect(Buffer.from(await client.readBinary(copy)).equals(await fs.readFile(outside))).toBe(true)
  expect(await ws.files.readable(outside)).toBe(copy)
  await fs.writeFile(outside, 'changed')
  const changed = await ws.files.readable(outside)
  expect(changed).not.toBe(copy)
  expect(Buffer.from(await client.readBinary(changed)).toString()).toBe('changed')
  expect((await fs.readdir(path.dirname(copy))).sort()).toEqual(['shot (2).png', 'shot.png'])
})

it('does not take a link in the workspace to a file outside for one of its own', async () => {
  const outside = path.join(ws.base, 'secret.png')
  await fs.writeFile(outside, 'out')
  const link = path.join(ws.root, 'link.png')
  await fs.symlink(outside, link)
  expect(await ws.files.readable(link)).not.toBe(link)
})

it('keeps the same bytes once, and says in words that a file is gone', async () => {
  const image = { name: 'pasted.png', bytes: Buffer.from('bytes') }
  const kept = await ws.files.readable(image)
  expect(await ws.files.readable({ ...image })).toBe(kept)
  expect(await fs.readFile(kept, 'utf8')).toBe('bytes')
  await expect(ws.files.readable(path.join(ws.base, 'gone.png'))).rejects.toThrow('gone.png is no longer there.')
})

it('gives a file the file server serves, also for one outside or in Cate\'s own data', async () => {
  const { fs: client } = await ws.connect()
  const outside = path.join(ws.base, 'shot.png')
  await fs.writeFile(outside, 'outside')
  const { path: stored } = await client.storeScreenshot('shot.png', Buffer.from('stored'))
  await expect(client.serveUrl(stored)).rejects.toThrow('Not a workspace file')
  for (const [file, content] of [[outside, 'outside'], [stored, 'stored']]) {
    const page = await fetch(await client.serveUrl(await ws.files.readable(file)))
    expect(await page.text()).toBe(content)
  }
})

it('puts the copy in the checkout it is asked for', async () => {
  const outside = path.join(ws.base, 'shot.png')
  const checkout = path.join(ws.base, 'checkout')
  await fs.mkdir(checkout)
  await fs.writeFile(outside, 'png')
  ws.files.paths.addCheckout(checkout)
  expect(path.dirname(await ws.files.readable(outside, checkout))).toBe(path.join(checkout, '.cate', 'tmp'))
})
