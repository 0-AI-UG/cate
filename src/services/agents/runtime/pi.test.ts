import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { AGENT_HOOK_SPECS, normalizeAgentHookPayload } from '../contract'
import { createAgentStatusMachine } from './status'

// Exercise user-visible state across a model step, extension dialog and abort.
test('Pi stays busy until settled, resumes after a dialog, and rejects stale completion', () => {
  const status = createAgentStatusMachine(() => {})
  status.notePresence('pty', true, false, 'pi')
  const post = (type: string, turnId = 'turn-1', extra = {}) => {
    const event = normalizeAgentHookPayload('pi', 'pty', { type, sessionId: 'session', turnId, ...extra })
    if (event) status.noteHookEvent(event)
    return event
  }
  post('before_agent_start')
  expect(post('turn_end')).toBeNull()
  expect(post('agent_end')).toBeNull()
  expect(status.status('pty')).toBe('running')
  post('ui_prompt_start', 'turn-1', { title: 'Choose an option' })
  expect(status.status('pty')).toBe('waitingForInput')
  expect(status.canReceivePrompt('pty')).toBe(false)
  post('ui_prompt_end')
  expect(status.status('pty')).toBe('running')
  post('before_agent_start', 'turn-2')
  post('agent_settled')
  expect(status.status('pty')).toBe('running')
  expect(post('agent_settled', 'turn-2', { aborted: true })?.interrupted).toBe(true)
  expect(status.canReceivePrompt('pty')).toBe(true)
})

test('Pi reports failed tools as steps but marks them ineligible for change capture', () => {
  const call = AGENT_HOOK_SPECS.pi.toolCall({ type: 'tool_execution_end', sessionId: 's', toolName: 'edit', toolCallId: 'c', input: { path: 'a', oldText: 'old', newText: 'new' }, result: {}, isError: true })
  expect(call).toMatchObject({ failed: true, callId: 'c', name: 'edit' })
})


test('closing an extension dialog opened while idle returns Pi to its normal prompt', () => {
  const status = createAgentStatusMachine(() => {})
  status.notePresence('pty', true, false, 'pi')
  for (const payload of [
    { type: 'session_start' },
    { type: 'ui_prompt_start', title: 'Choose an option' },
    { type: 'ui_prompt_end', idle: true },
  ]) status.noteHookEvent(normalizeAgentHookPayload('pi', 'pty', { sessionId: 's', ...payload })!)
  expect(status.canReceivePrompt('pty')).toBe(true)
  expect(status.status('pty')).toBe('waitingForInput')
  expect(AGENT_HOOK_SPECS.pi.toolCall({ type: 'tool_execution_end', toolName: 'bash', executed: false })).toBeNull()
})

type Handler = (event: Record<string, unknown>, ctx: unknown) => unknown

/** Runs Cate's Pi extension as Pi loads it; answers with its handlers. */
async function loadExtension(): Promise<Map<string, Handler>> {
  const source = AGENT_HOOK_SPECS.pi.projectFiles![0].build(null, {} as never)!
  const module = await import(`data:text/javascript,${encodeURIComponent(`${source}\n// ${Math.random()}`)}`) as { default(pi: unknown): void }
  const handlers = new Map<string, Handler>()
  module.default({ on: (type: string, handler: Handler) => handlers.set(type, handler) })
  return handlers
}
const ctx = { cwd: '/repo', sessionManager: { getSessionId: () => 's', getSessionFile: () => '/s.jsonl', getLeafId: () => 'l' } }

beforeEach(() => {
  for (const [name, value] of [['CATE_HOOK_ENDPOINT', 'http://x'], ['CATE_HOOK_TOKEN', 't'], ['CATE_TERMINAL_ID', 'pty']]) vi.stubEnv(name, value)
})
afterEach(() => { vi.unstubAllEnvs(); vi.unstubAllGlobals(); vi.useRealTimers(); delete process.env.CATE_PI_ROOT })

test('a Pi started by another reports its tools but never takes the terminal, and a reload of the first one still does', async () => {
  expect([...(await loadExtension()).keys()]).toContain('session_start')
  expect([...(await loadExtension()).keys()]).toContain('session_start')
  vi.stubEnv('CATE_PI_ROOT', '1')
  expect([...(await loadExtension()).keys()].sort()).toEqual(['tool_execution_end', 'tool_execution_start'])
})

test('reports what running subagents said at most once a second, without their thoughts', async () => {
  vi.useFakeTimers()
  const posted: Record<string, unknown>[] = []
  vi.stubGlobal('fetch', async (_url: string, { body }: { body: string }) => { posted.push(JSON.parse(body).payload); return { ok: true } })
  const update = (await loadExtension()).get('tool_execution_update')!
  const result = (text: string) => ({ agent: 'a', task: 'One', exitCode: -1, messages: [
    { role: 'toolResult', content: [{ type: 'text', text: 'long output' }] },
    { role: 'assistant', content: [{ type: 'thinking', thinking: 'hm' }, { type: 'text', text }] },
  ] })
  for (const text of ['Ha', 'Half']) update({ toolName: 'subagent', toolCallId: 'c', partialResult: { details: { results: [result(text)] } } }, ctx)
  update({ toolName: 'bash', toolCallId: 'b', partialResult: {} }, ctx)
  await vi.advanceTimersByTimeAsync(1_000)
  expect(posted).toHaveLength(1)
  expect(AGENT_HOOK_SPECS.pi.toolProgress!(posted[0])).toEqual({ sessionId: 's', callId: 'c', details: { results: [
    { agent: 'a', task: 'One', exitCode: -1, messages: [
      { role: 'toolResult', content: [{ type: 'text', text: 'long output' }] },
      { role: 'assistant', content: [{ type: 'text', text: 'Half' }] },
    ] },
  ] } })
  expect(normalizeAgentHookPayload('pi', 'pty', posted[0])).toBeNull()
})
