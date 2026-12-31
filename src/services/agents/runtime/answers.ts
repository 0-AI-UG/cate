// Whether an agent took the answer a client gave it for the person.

import type { AgentAnswer, AgentSendResult } from '../contract'

export interface AnswerTerminal {
  /** It still asks this. */
  open(): boolean
  /** Its turn runs, or it asks on. */
  running(): boolean
}

/** How long the CLI has to say that it got the answer, or stopped. */
const TAKEN_MS = 10_000
const LOOK_MS = 25

/** Whether it came to hold within `ms`. */
async function until(holds: () => boolean, ms: number): Promise<boolean> {
  for (const end = Date.now() + ms; !holds();) {
    if (Date.now() >= end) return false
    await new Promise((resolve) => setTimeout(resolve, LOOK_MS))
  }
  return true
}

/** Ok once the agent has the answer, and with a denial once its turn is over. */
export async function answerTaken(terminal: AnswerTerminal, answer: AgentAnswer): Promise<AgentSendResult> {
  if (!await until(() => !terminal.open(), TAKEN_MS)) return { ok: false, error: 'The agent did not take the answer. Look at its terminal.' }
  if (answer.kind !== 'deny') return { ok: true }
  return await until(() => !terminal.running(), TAKEN_MS) ? { ok: true } : { ok: false, error: 'It was denied, but the agent works on. Look at its terminal.' }
}
