// What a program in a PTY declares about itself: the Program Status Protocol
// (OSC 7501), `state=working:app=codex:...`. Some programs declare only to a
// terminal that answers their question whether it listens (`?`).

export type ProgramState = 'idle' | 'working' | 'blocked' | 'done' | 'error'

export interface ProgramStatus {
  state: ProgramState
  /** The program that says so, by its own name. */
  app?: string
}

const STATES: readonly string[] = ['idle', 'working', 'blocked', 'done', 'error'] satisfies ProgramState[]

export const PROGRAM_STATUS_OSC = 7501
export const PROGRAM_STATUS_REPLY = `\x1b]${PROGRAM_STATUS_OSC};?:states=${STATES.join(',')}:kinds=permission,question,auth\x1b\\`

/** One report's payload: the question, the program's own status, or null for
 *  anything else (a job of the program's has an `id`; a record is cleared). */
export function parseProgramStatus(payload: string): ProgramStatus | '?' | null {
  if (payload === '?') return '?'
  const fields = new Map(payload.split(':').map((field) => {
    const at = field.indexOf('=')
    return at < 0 ? [field, ''] : [field.slice(0, at), field.slice(at + 1)]
  }))
  const state = fields.get('state')
  if (!state || !STATES.includes(state) || fields.has('id')) return null
  const app = fields.get('app')
  return { state: state as ProgramState, ...(app ? { app } : {}) }
}
