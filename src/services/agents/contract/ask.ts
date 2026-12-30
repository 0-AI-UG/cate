// What an agent asks to be allowed, for a client that lets the person answer it
// there, the same for every CLI. Each adapter reads its own payload into it
// (hooks.ts); a question with other answers than yes and no has none, and is
// answered in the terminal. Pure.

import { toolName, toolRequest } from './tools'

export interface AgentAskContent {
  /** The whole command, or the tool and what it works on. */
  request: string
  /** The input of a tool Cate knows nothing about, or what else was said. */
  detail?: string
}

/** An open one: an answer names its `id`, so it never goes to a later one. */
export interface AgentAsk extends AgentAskContent { id: string }

/** A denial also stops the turn. */
export type AgentAnswer = 'allow' | 'deny'

const obj = (value: unknown): Record<string, unknown> =>
  value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {}
const words = (value: unknown): string | undefined => typeof value === 'string' && value.trim() ? value.trim() : undefined

/** What a tool call asks to be allowed. */
export function permissionAsk(name: string | null, input: unknown): AgentAskContent | undefined {
  const request = toolRequest(name, input)
  if (!request) return undefined
  const unknown = name && toolName(name) === name.trim() && request !== obj(input).command && Object.keys(obj(input)).length > 0
  return { request, ...(unknown ? { detail: JSON.stringify(input, null, 2) } : {}) }
}

const YES = /^(yes|allow)\b/i, NO = /^(no|deny|block|cancel)\b/i

/** What a prompt of Pi's asks (`prompt`: how an extension asked), `call` being
 *  the tool call it interrupts. Only a yes or no: its command is shown whole
 *  unless the prompt's own words have it. */
export function promptAsk(prompt: unknown, call: { name?: unknown; input?: unknown } | null): AgentAskContent | undefined {
  const { kind, title, message, options } = obj(prompt)
  if (kind !== 'confirm' && !(Array.isArray(options) && options.length === 2 && YES.test(String(options[0])) && NO.test(String(options[1])))) return undefined
  const said = [words(title), words(message)].filter(Boolean).join('\n')
  const about = call ? permissionAsk(words(call.name) ?? null, call.input) : undefined
  if (!about) return said ? { request: said } : undefined
  return { ...about, ...(said && !said.includes(about.request) ? { detail: [said, about.detail].filter(Boolean).join('\n') } : {}) }
}
