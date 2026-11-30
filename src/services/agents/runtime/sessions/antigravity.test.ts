import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { antigravitySessionStore } from './antigravity'

const sessionId = 'b1a03b3a-7277-4e8e-bc3c-1929e0d58ab3'
let homeDir = ''
const root = () => path.join(homeDir, '.gemini', 'antigravity-cli')
const transcript = () => path.join(root(), 'brain', sessionId, '.system_generated', 'logs', 'transcript_full.jsonl')
const context = () => ({ homeDir, session: { agentId: 'antigravity' as const, sessionId } })

beforeEach(async () => { homeDir = await mkdtemp(path.join(os.tmpdir(), 'cate-agy-')) })
afterEach(async () => { await rm(homeDir, { recursive: true, force: true }) })

describe('Antigravity session store', () => {
  it('reads the picker title from the conversation metadata cache', async () => {
    expect(await antigravitySessionStore.title(context())).toBeNull()
    await mkdir(path.join(root(), 'cache'), { recursive: true })
    await writeFile(path.join(root(), 'cache', 'conversation_metadata.json'), JSON.stringify({
      [sessionId]: { summary: { ID: sessionId, Title: 'Casual Greeting', Preview: 'oi' }, is_internal: false },
    }))
    expect(await antigravitySessionStore.title(context())).toBe('Casual Greeting')
  })

  it('reads user prompts and visible replies from transcript_full.jsonl', async () => {
    expect(await antigravitySessionStore.conversation(context())).toBeNull()
    expect(await antigravitySessionStore.files!(context())).toEqual([])
    await mkdir(path.dirname(transcript()), { recursive: true })
    // Steps as agy 1.5.20 wrote them (content trimmed).
    await writeFile(transcript(), [
      { step_index: 0, source: 'USER_EXPLICIT', type: 'USER_INPUT', status: 'DONE', created_at: '2026-11-30T11:56:35Z', content: '<USER_REQUEST>\nResponda apenas: ok\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-11-30T08:56:35-03:00.\n</ADDITIONAL_METADATA>' },
      { step_index: 1, source: 'MODEL', type: 'PLANNER_RESPONSE', status: 'DONE', created_at: '2026-11-30T11:56:36Z', content: 'ok' },
      { step_index: 2, source: 'SYSTEM', type: 'SYSTEM_MESSAGE', status: 'DONE', created_at: '2026-11-30T11:56:54Z', content: 'system notice' },
      { step_index: 3, source: 'MODEL', type: 'PLANNER_RESPONSE', status: 'DONE', created_at: '2026-11-30T11:56:55Z', content: '' },
    ].map((step) => JSON.stringify(step)).join('\n') + '\n')
    expect(await antigravitySessionStore.conversation(context())).toEqual([
      { role: 'user', text: 'Responda apenas: ok', createdAt: '2026-11-30T11:56:35.000Z' },
      { role: 'assistant', text: 'ok', createdAt: '2026-11-30T11:56:36.000Z' },
    ])
    expect(await antigravitySessionStore.files!(context())).toEqual([transcript()])
  })

  it('never reads outside the brain dir for an unsafe id', async () => {
    const unsafe = { homeDir, session: { agentId: 'antigravity' as const, sessionId: '../x' } }
    expect(await antigravitySessionStore.conversation(unsafe)).toBeNull()
  })
})
