import { appendFile, mkdtemp, rename, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { conversationParser, createConversationLog } from './conversationLog'

let directory: string
let file: string

beforeEach(async () => {
  directory = await mkdtemp(path.join(os.tmpdir(), 'cate-conversation-log-'))
  file = path.join(directory, 'transcript.jsonl')
})

afterEach(async () => {
  await rm(directory, { recursive: true, force: true })
})

const line = (text: string, role = 'assistant') => JSON.stringify({ role, text })

function fixture() {
  const parsed = vi.fn()
  const parser = conversationParser({ continuing: false }, (record, state, edits) => {
    parsed(record)
    if (typeof record.text !== 'string') return
    const role = record.role === 'user' ? 'user' : 'assistant'
    if (role === 'assistant' && state.continuing) edits.push(record.text)
    else edits.push({ role, text: record.text })
    state.continuing = role === 'assistant'
  })
  const log = createConversationLog()
  return { read: () => log.read(file, parser), parsed }
}

it('parses only appended records and leaves delivered snapshots unchanged', async () => {
  const { read, parsed } = fixture()
  await writeFile(file, Array.from({ length: 1_000 }, (_, i) => line(`Prompt ${i} ☕`, 'user')).join('\r\n') + '\r\n' + line('Reply') + '\n')
  const first = await read()
  expect(first).toHaveLength(1_001)
  expect(parsed).toHaveBeenCalledTimes(1_001)
  expect(await read()).toBe(first)
  expect(parsed).toHaveBeenCalledTimes(1_001)

  await appendFile(file, line(' continued') + '\n')
  const next = await read()
  expect(next).toHaveLength(1_001)
  expect(next?.at(-1)?.text).toBe('Reply continued')
  expect(first?.at(-1)?.text).toBe('Reply')
  expect(next?.[0]).toBe(first?.[0])
  expect(parsed).toHaveBeenCalledTimes(1_002)
})

it('shows a valid last line without counting it twice when its newline arrives', async () => {
  const { read } = fixture()
  const utf8 = Buffer.from(line(' 👍🏻'))
  await writeFile(file, line('Reply') + '\n')
  await appendFile(file, utf8.subarray(0, -4))
  expect(await read()).toEqual([{ role: 'assistant', text: 'Reply' }])

  await appendFile(file, utf8.subarray(-4))
  expect(await read()).toEqual([{ role: 'assistant', text: 'Reply 👍🏻' }])
  await appendFile(file, '\n' + line('!') + '\n')
  expect(await read()).toEqual([{ role: 'assistant', text: 'Reply 👍🏻!' }])
})

it('restarts on a truncation, changed checkpoint, or replacement file', async () => {
  const { read, parsed } = fixture()
  await writeFile(file, line('Old session', 'user') + '\n' + line('Answer') + '\n')
  await read()

  await writeFile(file, line('Rewritten past prompt', 'user') + '\n' + line('A longer new answer') + '\n')
  expect((await read())?.map(({ text }) => text)).toEqual(['Rewritten past prompt', 'A longer new answer'])
  expect(parsed).toHaveBeenCalledTimes(4)

  await writeFile(file, line('One', 'user') + '\n')
  expect((await read())?.map(({ text }) => text)).toEqual(['One'])

  await rename(file, path.join(directory, 'archived.jsonl'))
  await writeFile(file, line('New session', 'user') + '\n')
  expect((await read())?.map(({ text }) => text)).toEqual(['New session'])
})
