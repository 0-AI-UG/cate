// What Cate wants from an agent whose Cate code runs inside its CLI
// (`takes`): that code waits here, over the hook endpoint, for the next
// prompt or interrupt, and beside that for the answer to each thing it asks.
// A command goes only to a side that waits right now, so none is taken later
// than meant or twice.

import type { AgentAnswer } from '../../contract'

export type AgentCommand =
  /** `sessionId`: the conversation it is for, as Cate shows it. */
  | { kind: 'prompt'; text: string; sessionId: string }
  | { kind: 'interrupt'; sessionId?: string }
  | { kind: 'answer'; answer: AgentAnswer }

export interface AgentLinks {
  /** The next command, of what `askId` asks when given; null when there is none
   *  for now, 'over' when another waits in its place. `gone`: nobody waits any
   *  more. */
  next(terminalId: string, askId: string | undefined, gone: AbortSignal): Promise<AgentCommand | 'over' | null>
  /** Hands it over; false when the agent did not come for it. */
  give(terminalId: string, command: AgentCommand, askId?: string): Promise<boolean>
  /** Nothing is asked under this id any more. */
  settled(terminalId: string, askId: string): void
  forget(terminalId: string): void
}

/** How long one side waits at a time: below what any HTTP client gives up at. */
const WAIT_MS = 25_000
/** An agent that is there comes back for the next command long before. */
const TAKEN_MS = 3_000

export function createAgentLinks(): AgentLinks {
  /** Who waits, by terminal and ask. */
  const waiting = new Map<string, Map<string, (next: AgentCommand | 'over' | null) => void>>()
  /** Told when somebody comes to wait. */
  const comes = new Set<() => void>()

  return {
    next(terminalId, askId = '', gone) {
      const sides = waiting.get(terminalId) ?? new Map<string, (next: AgentCommand | 'over' | null) => void>()
      waiting.set(terminalId, sides)
      sides.get(askId)?.('over')
      return new Promise((resolve) => {
        const done = (next: AgentCommand | 'over' | null): void => {
          clearTimeout(timer)
          gone.removeEventListener('abort', left)
          if (sides.get(askId) === done) sides.delete(askId)
          resolve(next)
        }
        const left = (): void => done(null)
        const timer = setTimeout(left, WAIT_MS)
        timer.unref?.()
        gone.addEventListener('abort', left)
        sides.set(askId, done)
        for (const come of [...comes]) come()
      })
    },
    give(terminalId, command, askId = '') {
      return new Promise((resolve) => {
        const done = (taken: boolean): void => {
          clearTimeout(timer)
          comes.delete(look)
          resolve(taken)
        }
        const look = (): void => {
          const side = waiting.get(terminalId)?.get(askId)
          if (!side) return
          side(command)
          done(true)
        }
        const timer = setTimeout(() => done(false), TAKEN_MS)
        comes.add(look)
        look()
      })
    },
    settled(terminalId, askId) {
      waiting.get(terminalId)?.get(askId)?.(null)
    },
    forget(terminalId) {
      for (const done of [...waiting.get(terminalId)?.values() ?? []]) done(null)
      waiting.delete(terminalId)
    },
  }
}
