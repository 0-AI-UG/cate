// What each agent CLI's hooks, or Cate's code inside it, post as it works, one table for every CLI, so a
// test says what happens once and runs it for all of them. Recorded from
// claude 2.1.358, codex 0.180.0, opencode 1.19.6 and pi 1.4.0 and trimmed; the
// real CLIs run the same states in services/agents/runtime/live.

import { appendFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import type { AgentId } from '@services/agents/contract'

/** What a subagent does, by the id its CLI gives it. */
export interface SubagentPayloads {
  id: string
  /** The call that starts it, and it starting. */
  start(): object[]
  tool(id: string): object[]
  toolDone(id: string, output: string): object[]
  end(): object[]
}

export interface AgentCliPayloads {
  /** A prompt was taken: a turn of its own, `t1` unless named. */
  start(turn?: string): object[]
  tool(id: string, command?: string): object[]
  toolDone(id: string, result?: { command?: string; output?: string; exit?: number }): object[]
  end(): object[]
  ask(): object[]
  answer(): object[]
  compact(): object[]
  compacted(): object[]
  fail(message: string): object[]
  interrupt(): object[]
  /** Asks to run `rm -rf build`, and the person allows it. */
  permit(): object[]
  allowed(): object[]
  compactFailed(message: string): object[]
  /** After the person pressed Esc. */
  compactCancelled(): object[]
  subagent: SubagentPayloads
  /** A command left running in the background; null for a CLI without. */
  background: {
    leave(id: string, command: string): object[]
    /** The turn ends while `id` runs on. */
    end(id: string, command: string): object[]
    /** It ended, and what the CLI does then. */
    done(id: string): object[]
  } | null
}

const remove = { tool_name: 'Bash', tool_input: { command: 'rm -rf build' } }
/** What `ask` asks, in every CLI. */
const QUESTION = { question: 'Which color?', options: [{ label: 'Red' }, { label: 'Blue' }] }
const questions = [QUESTION]
const at = (offset = 0) => new Date(Date.now() + offset).toISOString()

/** `dir` holds the transcript a CLI writes. */
export function agentCliPayloads(agentId: AgentId, dir: string, session = 's'): AgentCliPayloads {
  const transcript = path.join(dir, `${session}.jsonl`)
  writeFileSync(transcript, '')
  const record = (...lines: object[]) => {
    appendFileSync(transcript, lines.map((line) => `${JSON.stringify(line)}\n`).join(''))
    return []
  }
  let turn = 't1'
  const inTurn = (id = 't1') => { turn = id }

  if (agentId === 'claude-code') {
    const said = (name: string, extra: object = {}) => ({ hook_event_name: name, session_id: session, transcript_path: transcript, ...extra })
    /** Of the turn that runs. */
    const hook = (name: string, extra: object = {}) => said(name, { turn_id: turn, ...extra })
    const begins = (prompt: string) => [said('UserPromptSubmit', { prompt }), hook('TurnStart', { prompt })]
    const bash = (id: string, command = 'sleep 12') => ({ tool_use_id: id, tool_name: 'Bash', tool_input: { command, description: `Run ${id}` } })
    const asks = (call: { tool_use_id: string }) => [hook('PreToolUse', call), hook('Ask', { ...call, ask_id: call.tool_use_id })]
    const agent = { agent_id: 'sub-1', agent_type: 'general-purpose' }
    const running = [{ id: 'sub-1', type: 'subagent', status: 'running', description: 'Look around' }]
    let working: object[] = []
    return {
      start: (id) => { inTurn(id); return begins('go') },
      tool: (id, command) => [hook('PreToolUse', bash(id, command))],
      toolDone: (id, { command, output = '', exit = 0 } = {}) => [exit === 0
        ? hook('PostToolUse', { ...bash(id, command), tool_response: { stdout: output, stderr: '', interrupted: false } })
        : hook('PostToolUseFailure', { ...bash(id, command), error: `Exit code ${exit}\n${output}` })],
      end: () => [hook('TurnEnd', { background_tasks: working })],
      ask: () => asks({ tool_use_id: 'q', tool_name: 'AskUserQuestion', tool_input: { questions } } as { tool_use_id: string }),
      answer: () => [hook('AskEnd', { ask_id: 'q' }), hook('PostToolUse', { tool_use_id: 'q', tool_name: 'AskUserQuestion' })],
      compact: () => [said('PreCompact', { trigger: 'manual' })],
      compacted: () => [said('SessionStart', { source: 'compact' }), said('PostCompact', { trigger: 'manual' }), said('State', { state: 'idle' })],
      fail: (message) => [hook('TurnEnd', { error: message })],
      interrupt: () => [hook('TurnEnd', { interrupted: true })],
      permit: () => asks({ tool_use_id: 'p', ...remove }),
      allowed: () => [hook('AskEnd', { ask_id: 'p' }), hook('PostToolUse', { tool_use_id: 'p', ...remove })],
      // Said by the agent that compacts.
      compactFailed: (message) => [said('StopFailure', { agent_id: 'compactor', last_assistant_message: message }), said('State', { state: 'idle' })],
      compactCancelled: () => [said('State', { state: 'idle' })],
      subagent: {
        id: 'sub-1',
        start: () => {
          working = running
          const call = { tool_use_id: 'spawn', tool_name: 'Agent', tool_input: { description: 'Look around', prompt: 'Look at it all' } }
          return [hook('PreToolUse', call), hook('PostToolUse', { ...call, tool_response: { isAsync: true, status: 'async_launched', agentId: 'sub-1' } }), hook('SubagentStart', agent)]
        },
        tool: (id) => [hook('PreToolUse', { ...agent, ...bash(id) })],
        toolDone: (id, output) => [hook('PostToolUse', { ...agent, ...bash(id), tool_response: { stdout: output, stderr: '' } })],
        end: () => { working = []; return [hook('SubagentStop', { ...agent, background_tasks: running })] },
      },
      background: {
        leave: (id, command) => [hook('PreToolUse', bash(id, command)), hook('PostToolUse', { ...bash(id, command), tool_response: { stdout: '', stderr: '', backgroundTaskId: `task-${id}` } })],
        end: (id, command) => [hook('TurnEnd', { background_tasks: [{ id: `task-${id}`, type: 'shell', status: 'running', description: `Run ${id}`, command }] })],
        // It starts a turn of its own to say so.
        done: (id) => {
          inTurn(`after-${id}`)
          return [...begins(`<task-notification>\n<task-id>task-${id}</task-id>\n<status>completed</status>\n<summary>Background command "Run ${id}" completed (exit code 0)</summary>\n</task-notification>`), hook('TurnEnd', { background_tasks: [] })]
        },
      },
    }
  }

  if (agentId === 'codex') {
    const said = (name: string, extra: object = {}) => ({ hook_event_name: name, session_id: session, cwd: dir, transcript_path: transcript, ...extra })
    /** Of the turn that runs. */
    const hook = (name: string, extra: object = {}) => said(name, { turn_id: turn, ...extra })
    const bash = (id: string, command = 'sleep 12') => ({ tool_use_id: id, tool_name: 'Bash', tool_input: { command } })
    /** One that ran on ended after its turn. */
    const late = (id: string, output: string, extra: object = {}) => said('PostToolUse', { ...bash(id), tool_response: { output, ...extra } })
    const agent = { agent_id: 'sub-1', turn_id: 'sub-turn' }
    const running = new Set<string>()
    return {
      start: (id) => { inTurn(id); return [hook('TurnStart')] },
      tool: (id, command) => { running.add(id); return [hook('PreToolUse', bash(id, command))] },
      toolDone: (id, { command, output = '', exit = 0 } = {}) => { running.delete(id); return [hook('PostToolUse', { ...bash(id, command), tool_response: { output, ...(exit === 0 ? {} : { status: 'failed' }) } })] },
      end: () => [hook('TurnEnd')],
      ask: () => [hook('Ask', { ask_id: `${session}:1`, tool_use_id: 'q', answerable: false, tool_name: 'request_user_input', tool_input: { questions } })],
      answer: () => [said('AskEnd', { ask_id: `${session}:1` })],
      compact: () => { inTurn('c1'); return [hook('PreCompact')] },
      compacted: () => [hook('PostCompact'), hook('TurnEnd')],
      fail: (message) => [hook('TurnEnd', { error: JSON.stringify({ error: { type: 'invalid_request_error', message } }) })],
      // What still ran is said to end once it does, here at once.
      interrupt: () => { const ran = [...running]; running.clear(); return [hook('TurnEnd', { interrupted: true }), ...ran.map((id) => late(id, '', { status: 'failed' }))] },
      permit: () => [hook('PreToolUse', { tool_use_id: 'p', ...remove }), hook('Ask', { ask_id: `${session}:2`, tool_use_id: 'p', answerable: true, ...remove })],
      allowed: () => [said('AskEnd', { ask_id: `${session}:2` }), hook('PostToolUse', { tool_use_id: 'p', ...remove, tool_response: { output: '' } })],
      compactFailed: (message) => [hook('TurnEnd', { error: message })],
      compactCancelled: () => [hook('TurnEnd', { interrupted: true })],
      subagent: {
        id: 'sub-1',
        start: () => {
          const call = { tool_use_id: 'spawn', tool_name: 'spawn_agent', tool_input: { description: 'look' } }
          return [hook('PreToolUse', call), hook('PostToolUse', { ...call, tool_response: { output: '' } }), hook('SubagentStart', agent)]
        },
        tool: (id) => [hook('PreToolUse', { ...agent, ...bash(id) })],
        toolDone: (id, output) => [hook('PostToolUse', { ...agent, ...bash(id), tool_response: { output } })],
        end: () => [hook('SubagentStop', agent)],
      },
      background: {
        leave: (id, command) => [hook('PreToolUse', bash(id, command))],
        end: () => [hook('TurnEnd')],
        done: (id) => [late(id, 'All good\n')],
      },
    }
  }

  if (agentId === 'opencode') {
    const event = (type: string, extra: object = {}) => ({ type, sessionID: session, ...extra })
    const part = (callID: string, status: string, state: object = {}, tool = 'bash', extra: object = {}) =>
      event('message.part.updated', { part: { type: 'tool', tool, callID, state: { status, input: { command: 'sleep 12', description: `Run ${callID}` }, ...state } }, ...extra })
    const own = { sessionID: 'sub-1', parentID: session }
    const task = { input: { description: 'Look around', prompt: 'Look at it all' } }
    const idle = () => event('session.status', { status: { type: 'idle' } })
    const self: AgentCliPayloads = {
      start: () => [event('session.status', { status: { type: 'busy' } })],
      tool: (id, command) => [part(id, 'running', command ? { input: { command } } : {})],
      toolDone: (id, { command, output = '', exit = 0 } = {}) => [part(id, 'completed', { output, metadata: { output, exit }, ...(command ? { input: { command } } : {}) })],
      end: () => [idle()],
      ask: () => [event('question.asked', { requestID: 'que_q', questions })],
      answer: () => [event('question.replied', { requestID: 'que_q' })],
      compact: () => [event('message.part.updated', { part: { type: 'compaction', auto: false } }), event('session.status', { status: { type: 'busy' } })],
      compacted: () => [event('session.compacted'), idle()],
      fail: (message) => [event('session.error', { error: { name: 'APIError', data: { message } } }), idle()],
      interrupt: () => [event('session.error', { error: { name: 'MessageAbortedError', data: { message: 'Aborted' } } }), idle()],
      permit: () => [part('p', 'running'), event('permission.asked', { requestID: 'per_p', callID: 'p', permission: 'bash', metadata: { command: 'rm -rf build' } })],
      allowed: () => [event('permission.replied', { requestID: 'per_p' }), part('p', 'completed')],
      compactFailed: (message) => self.fail(message),
      compactCancelled: () => self.interrupt(),
      subagent: {
        id: 'sub-1',
        start: () => [part('spawn', 'running', task, 'task')],
        tool: (id) => [part(id, 'running', {}, 'bash', own)],
        toolDone: (id, output) => [part(id, 'completed', { output, metadata: { exit: 0 } }, 'bash', own)],
        end: () => [part('spawn', 'completed', { ...task, output: 'Looked.' }, 'task')],
      },
      background: null,
    }
    return self
  }

  const event = (type: string, extra: object = {}) => ({ type, sessionId: session, turnId: turn, ...extra })
  const call = (id: string, command = 'sleep 12') => ({ toolCallId: id, toolName: 'bash', input: { command } })
  const spawn = { toolCallId: 'spawn', toolName: 'subagent', input: { agent: 'scout', task: 'Look at it all' } }
  let words: object[] = []
  const progress = (...messages: object[]) => {
    words = [...words, ...messages]
    return [event('tool_execution_update', { toolCallId: 'spawn', details: { results: [{ agent: 'scout', task: 'Look at it all', messages: words }] } })]
  }
  return {
    start: (id) => { inTurn(id); return [event('before_agent_start')] },
    tool: (id, command) => [event('tool_execution_start', call(id, command))],
    toolDone: (id, { command, output = '', exit = 0 } = {}) => [event('tool_execution_end', {
      ...call(id, command), result: { content: [{ type: 'text', text: output }] }, isError: exit !== 0, executed: true,
    })],
    end: () => [event('agent_settled', { aborted: false })],
    ask: () => [event('ui_prompt_start', { title: QUESTION.question, prompt: { id: 'prompt-q', kind: 'select', title: QUESTION.question, options: ['Red', 'Blue'] }, calls: [{ id: 'q', name: 'question', input: QUESTION }] })],
    answer: () => [event('ui_prompt_end', { prompt: { id: 'prompt-q' }, idle: false })],
    compact: () => [event('session_before_compact', { reason: 'manual' })],
    compacted: () => [event('session_compact', { reason: 'manual' })],
    fail: (message) => [event('agent_settled', { aborted: false, error: message })],
    interrupt: () => [event('agent_settled', { aborted: true })],
    // Pi asks through its extensions, in their words.
    permit: () => [event('ui_prompt_start', { title: 'Run it?', prompt: { id: 'prompt-p', kind: 'confirm', title: 'Run it?' }, calls: [{ id: 'p', name: 'bash', input: { command: 'rm -rf build' } }] })],
    allowed: () => [event('ui_prompt_end', { prompt: { id: 'prompt-p' }, idle: false })],
    compactFailed: (message) => [event('session_compact_failed', { reason: 'manual', error: message })],
    compactCancelled: () => [event('session_compact_failed', { reason: 'manual', aborted: true })],
    subagent: {
      // Its call and place.
      id: 'spawn:0',
      start: () => [event('tool_execution_start', spawn)],
      tool: (id) => progress({ role: 'assistant', timestamp: Date.now(), content: [{ type: 'toolCall', id, name: 'bash', arguments: { command: 'sleep 12' } }] }),
      toolDone: (id, output) => progress({ role: 'toolResult', toolCallId: id, isError: false, content: [{ type: 'text', text: output }] }),
      end: () => [event('tool_execution_end', { ...spawn, result: { content: [], details: { results: [{ agent: 'scout', task: 'Look at it all', messages: words, exitCode: 0 }] } }, executed: true })],
    },
    background: null,
  }
}
