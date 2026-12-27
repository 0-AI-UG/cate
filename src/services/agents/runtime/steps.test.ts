import { mkdtempSync, realpathSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import type { AgentStep } from '../contract'
import { agentStepWords, createAgentStepLog } from './steps'

let dir: string
afterEach(() => { if (dir) rmSync(dir, { recursive: true, force: true }) })

describe('agentStepWords', () => {
  const call = (name: string, input: unknown) => ({ name, input, output: undefined })

  it('names a step by the checkout files an edit touched, relative to it', () => {
    dir = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'cate-steps-')))
    const patch = `*** Begin Patch\n*** Update File: ${path.join(dir, 'a.ts')}\n@@\n-a\n+b\n*** Add File: b.ts\n+c\n*** End Patch`
    expect(agentStepWords(call('apply_patch', { command: patch }), dir)).toEqual({ tool: 'Edit', subject: 'a.ts, b.ts' })
  })

  it('puts a path in the checkout relative to it, and leaves one outside as it is', () => {
    dir = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'cate-steps-')))
    expect(agentStepWords(call('Read', { file_path: path.join(dir, 'src', 'a.ts') }), dir).subject).toBe('src/a.ts')
    expect(agentStepWords(call('Read', { file_path: '/etc/hosts' }), dir).subject).toBe('/etc/hosts')
    expect(agentStepWords(call('Bash', { command: 'ls -la' }), dir).subject).toBe('ls -la')
    expect(agentStepWords(call('Read', { file_path: path.join(dir, 'a.ts') }), null).subject).toBe(path.join(dir, 'a.ts'))
  })

  it('carries what a chat previews: an image it read, a page or text it edited, none it only read', () => {
    dir = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'cate-steps-')))
    expect(agentStepWords(call('Read', { file_path: 'out/shot.png' }), dir)).toMatchObject({ subject: 'out/shot.png', file: path.join(dir, 'out', 'shot.png') })
    expect(agentStepWords(call('Read', { file_path: 'a.ts' }), dir)).not.toHaveProperty('file')
    expect(agentStepWords(call('Read', { file_path: 'plan.md' }), dir)).not.toHaveProperty('file')
    const patch = '*** Begin Patch\n*** Add File: a.ts\n+a\n*** Add File: docs/plan.md\n+b\n*** End Patch'
    expect(agentStepWords(call('apply_patch', { command: patch }), dir).file).toBe(path.join(dir, 'docs', 'plan.md'))
  })
})

describe('agent step log', () => {
  const T = 'pty'
  const setup = () => {
    let clock = 0
    const said: Array<AgentStep & { by?: string }> = []
    const log = createAgentStepLog((_terminal, step, by) => { said.push({ ...step, ...(by ? { by } : {}) }) }, () => clock)
    return { log, said, last: () => said.at(-1), at: (ms: number) => { clock = ms } }
  }
  const start = { phase: 'start', callId: 'a', name: 'Bash', input: { command: 'npm test\nnpm run lint', description: 'Check it' } } as const

  it('says a call once when it starts, and once when it ends, with what came of it', () => {
    const { log, said, at } = setup()
    log.use(T, start, null)
    log.use(T, start, null)
    at(4000)
    log.use(T, { phase: 'end', callId: 'a', output: '\x1b[31mred\x1b[0m', failed: true }, null)
    log.use(T, { phase: 'end', callId: 'a', output: 'red', failed: true }, null)
    expect(said).toEqual([
      { id: 'a', state: 'running', tool: 'Bash', subject: 'npm test', description: 'Check it', detail: 'npm test\nnpm run lint', at: '1970-01-01T00:00:00.000Z' },
      { id: 'a', state: 'failed', tool: 'Bash', subject: 'npm test', description: 'Check it', detail: 'npm test\nnpm run lint', output: 'red', at: '1970-01-01T00:00:00.000Z', endedAt: '1970-01-01T00:00:04.000Z' },
    ])
  })

  it('keeps a background call running through the turn\'s end, until its task ended', () => {
    const { log, last } = setup()
    log.use(T, start, null)
    log.use(T, { phase: 'background', callId: 'a', task: 'task-1' }, null)
    log.settle(T, new Map([['a', true]]))
    expect(last()).toMatchObject({ state: 'running', background: true })
    log.use(T, { phase: 'end', task: 'other' }, null)
    expect(last()).toMatchObject({ state: 'running' })
    log.use(T, { phase: 'end', task: 'task-1' }, null)
    expect(last()).toMatchObject({ id: 'a', state: 'done', background: true })
  })

  it('stops what the turn left behind, and takes its own late end over that', () => {
    const { log, last } = setup()
    log.use(T, start, null)
    log.settle(T, new Map())
    expect(last()).toMatchObject({ state: 'stopped' })
    log.use(T, { phase: 'end', callId: 'a', output: 'ok' }, null)
    expect(last()).toMatchObject({ state: 'done', output: 'ok' })
  })

  it('keeps an agent\'s calls apart from those of the agent that started it, also under one id', () => {
    const { log, said, last } = setup()
    log.use(T, start, null)
    log.use(T, { ...start, subagentId: 'sub' }, null)
    log.settle(T, new Map())
    expect(last()).toMatchObject({ id: 'a', state: 'stopped' })
    expect(last()).not.toHaveProperty('by')
    log.settleSubagent(T, 'sub')
    expect(last()).toMatchObject({ by: 'sub', state: 'stopped' })
    expect(said).toHaveLength(4)
  })

  it('takes an id used again as a new call, and leaves none running once the process is gone', () => {
    const { log, last, at } = setup()
    log.use(T, start, null)
    log.use(T, { phase: 'end', callId: 'a' }, null)
    at(9000)
    log.use(T, start, null)
    expect(last()).toMatchObject({ state: 'running', at: '1970-01-01T00:00:09.000Z' })
    log.drop(T)
    expect(last()).toMatchObject({ state: 'stopped' })
  })
})
