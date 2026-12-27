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
  expect(path.basename(copy)).toMatch(/-shot\.png$/)
  expect(Buffer.from(await client.readBinary(copy)).equals(await fs.readFile(outside))).toBe(true)
  expect(await ws.files.readable(outside)).toBe(copy)
  await fs.writeFile(outside, 'changed')
  const changed = await ws.files.readable(outside)
  expect(changed).not.toBe(copy)
  expect(Buffer.from(await client.readBinary(changed)).toString()).toBe('changed')
  expect((await fs.readdir(path.dirname(copy))).filter((name) => name.endsWith('.partial'))).toEqual([])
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
