// What a real agent CLI did in a live story, recorded once and replayed in CI
// without the CLI: its hook posts, what it declared about itself, its session's
// messages, what the person did, and what the chat and threads showed. Record
// with CATE_RECORD_TRACES=1 (mixedInterruptions.itest.ts); the replay is
// shells/mobile/core/agentTraces.test.ts.

import { mkdir, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import type { AddressInfo } from 'node:net'
import path from 'node:path'
import type { AgentAnswer, AgentConversationMessage, AgentId } from '@services/agents/contract'
import type { AgentCommand } from '@services/agents/runtime/hooks/links'
import type { ProgramStatus } from '@services/terminal/runtime'

export type AgentTraceEntry =
  | { hook: Record<string, unknown> }
  | { declared: ProgramStatus['state'] }
  | { messages: AgentConversationMessage[] }
  /** The person typed into the terminal. */
  | { typed: string }
  | { sent: string; now?: true }
  | { answered: AgentAnswer }
  /** Cate did it (`did` in agentChatHarness.ts): what the CLI did next follows
   *  from it. */
  | { did: string }
  | { shows: { chat: object; phase: string | null } }

export interface AgentTrace { agentId: AgentId; cli: string; story: string; entries: AgentTraceEntry[] }

export const TRACES = path.join(import.meta.dirname, 'agentTraces')

const answerWords = (answer: AgentAnswer): string =>
  answer.kind === 'allow' ? answer.always ? 'always' : 'allow' : answer.kind === 'answers' ? JSON.stringify(answer.answers) : answer.kind === 'revise' ? `revise ${answer.text}` : 'deny'

/** A command Cate gave an agent, as a trace says it. */
export const commandWords = (command: AgentCommand): string =>
  command.kind === 'prompt' ? `prompt:${command.text}` : command.kind === 'answer' ? `answer:${answerWords(command.answer)}` : command.kind

export interface AgentTraceRecorder {
  add(entry: AgentTraceEntry): void
  /** The hook endpoint for the CLI: records each post and passes it on. */
  endpoint(target: string): Promise<string>
  /** Cate hangs up on every post while it is `busy`. */
  busy(busy: boolean): void
  save(): Promise<void>
  close(): void
}

export function createAgentTraceRecorder(trace: Omit<AgentTrace, 'entries'>, directory: string): AgentTraceRecorder {
  const entries: AgentTraceEntry[] = []
  let target = '', tooBusy = false
  const server = createServer((request, response) => {
    const chunks: Buffer[] = []
    // An agent that waits no more is not given anything.
    const gone = new AbortController()
    response.on('close', () => { if (!response.writableEnded) gone.abort() })
    request.on('data', (chunk: Buffer) => { chunks.push(chunk) })
    request.on('end', () => { void (async () => {
      if (tooBusy && request.url === '/hook') { request.socket.destroy(); return }
      const body = Buffer.concat(chunks)
      if (request.url === '/hook') entries.push({ hook: (JSON.parse(body.toString('utf8')) as { payload: Record<string, unknown> }).payload })
      const answer = await fetch(target + request.url, {
        method: request.method,
        headers: Object.fromEntries(['content-type', 'authorization', 'x-cate-post'].flatMap((name) => request.headers[name] ? [[name, String(request.headers[name])]] : [])),
        ...(body.length ? { body } : {}),
        signal: gone.signal,
      })
      const said = Buffer.from(await answer.arrayBuffer())
      if (request.url === '/commands' && answer.status === 200) entries.push({ did: commandWords(JSON.parse(said.toString('utf8')) as AgentCommand) })
      response.writeHead(answer.status, { 'content-type': answer.headers.get('content-type') ?? 'text/plain' })
      response.end(said)
    })().catch(() => { response.statusCode = 502; response.end() }) })
  })
  return {
    add: (entry) => { entries.push(structuredClone(entry)) },
    async endpoint(url) {
      target = url
      await new Promise<void>((resolve) => { server.listen(0, '127.0.0.1', resolve) })
      return `http://127.0.0.1:${(server.address() as AddressInfo).port}`
    },
    busy: (busy) => { tooBusy = busy },
    async save() {
      const folder = path.join(TRACES, trace.agentId)
      await mkdir(folder, { recursive: true })
      const lines = entries.map((entry) => `    ${JSON.stringify(entry).replaceAll(directory, '/work')}`).join(',\n')
      const { agentId, cli, story } = trace
      await writeFile(path.join(folder, `${story.replace(/[^a-z0-9]+/gi, '-').toLowerCase()}.json`),
        `{\n  "agentId": ${JSON.stringify(agentId)},\n  "cli": ${JSON.stringify(cli)},\n  "story": ${JSON.stringify(story)},\n  "entries": [\n${lines}\n  ]\n}\n`)
    },
    close: () => { server.close(); server.closeAllConnections() },
  }
}
