import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, expect, it } from 'vitest'
import { readPreview } from './files'

let dir = ''
afterEach(async () => { await rm(dir, { recursive: true, force: true }) })

it('reads an image whole and the start of a text, and nothing else', async () => {
  dir = await mkdtemp(path.join(os.tmpdir(), 'cate-preview-'))
  const write = async (name: string, content: string) => { await writeFile(path.join(dir, name), content); return path.join(dir, name) }
  const text = (data?: string) => Buffer.from(data ?? '', 'base64').toString()
  const image = await readPreview(await write('a.png', 'x'.repeat(40_000)))
  expect([image?.type, text(image?.data).length]).toEqual(['image/png', 40_000])
  const markdown = await readPreview(await write('a.md', `# Plan\n${'y'.repeat(40_000)}`))
  expect([markdown?.type, text(markdown?.data).slice(0, 7), text(markdown?.data).length]).toEqual(['text/markdown', '# Plan\n', 16_384])
  expect(await readPreview(await write('a.ts', 'z'))).toBeNull()
  expect(await readPreview(path.join(dir, 'gone.md'))).toBeNull()
})
