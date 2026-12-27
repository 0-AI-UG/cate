// Resume stamps: decides when a terminal's agent session becomes the stamp
// the terminal panel persists and types back as a resume command on restore.
//
// Identity comes from hook events only. There is deliberately no store
// scanning fallback: an agent whose hooks never speak has no stamp, because a
// guessed stamp risks resuming the wrong session, which is worse than a
// plain-shell restore. Presence is the authority on "agent gone": its falling
// edge clears the stamp, and the next run proves itself through fresh events.
//
// A stamp is only worth persisting if resuming it works. Claude announces an
// id before its transcript exists, so it is stamped from its first turn event
// (resume.fromSessionStart).

import { AGENT_DEFS, type AgentHookEvent, type AgentSessionLocator, type TerminalResumeStamp } from '../contract'

interface StampState {
  /** Dedup key of the last emitted stamp. */
  key?: string | null
  latest?: AgentSessionLocator
  /** Ingest counter: an async cwd lookup drops its result when a newer event
   *  (or a clear) landed while it was in flight. */
  seq: number
}

export interface ResumeStampsDeps {
  /** The terminal's current cwd, for events that carry none. */
  getCwd(terminalId: string): Promise<string | null>
  /** A stamp changed (null clears it). Deduplicated. */
  emit(terminalId: string, stamp: TerminalResumeStamp | null): void
}

export interface ResumeStamps {
  ingest(event: AgentHookEvent): void
  /** Presence falling edge: the agent exited while the terminal lives on. */
  clear(terminalId: string): void
  /** The session the terminal's hooks last named, stamped or not. */
  latest(terminalId: string): AgentSessionLocator | undefined
  drop(terminalId: string): void
}

export function createResumeStamps(deps: ResumeStampsDeps): ResumeStamps {
  const states = new Map<string, StampState>()

  const stateFor = (terminalId: string): StampState => {
    let st = states.get(terminalId)
    if (!st) {
      st = { seq: 0 }
      states.set(terminalId, st)
    }
    return st
  }

  const emit = (terminalId: string, stamp: TerminalResumeStamp | null): void => {
    const st = stateFor(terminalId)
    const key = stamp ? `${stamp.agentId}\0${stamp.sessionId}\0${stamp.cwd}` : null
    if (st.key === key) return
    st.key = key
    deps.emit(terminalId, stamp)
  }

  return {
    /**
     * session-end clears the stamp (a /clear rotation's follow-up
     * session-start carries the new id and re-stamps under the same gating);
     * any other event with a session id stamps, except a session-start of an
     * agent whose sessions are not resumable yet at that point. The cwd is
     * the event's own, else the terminal's current one.
     */
    ingest(event) {
      const { terminalId } = event
      if (event.kind === 'session-title' || event.kind === 'activity' || event.kind === 'input-submit' || event.kind === 'input-cancel') return
      const st = stateFor(terminalId)
      const agent = AGENT_DEFS[event.agentId]
      if (event.kind === 'session-end') {
        if (!event.sessionId) return
        if (st.latest && (
          st.latest.agentId !== event.agentId ||
          st.latest.sessionId !== event.sessionId
        )) return
        st.seq++
        st.latest = undefined
        emit(terminalId, null)
        return
      }
      if (event.sessionId == null) return
      // A late completion/tool event cannot select the conversation that a
      // newer start replaced.
      if (st.latest && (event.kind === 'turn-end' || event.kind === 'turn-resume')
        && (st.latest.agentId !== event.agentId || st.latest.sessionId !== event.sessionId)) return
      st.seq++
      const { agentId, sessionId } = event
      const identity = { agentId, sessionId, ...(event.cwd ? { cwd: event.cwd } : {}),
        ...(event.transcriptPath ? { transcriptPath: event.transcriptPath } : {}),
        ...(event.leafId !== undefined ? { leafId: event.leafId } : {}) }
      if (event.kind === 'session-start' && !agent?.resume.fromSessionStart) {
        const previous = st.latest
        st.latest = identity
        // A new session replaced the stamped one without ending it first:
        // the old stamp no longer runs here.
        if (previous?.agentId === agentId && previous.sessionId !== sessionId) emit(terminalId, null)
        return
      }
      st.latest = identity
      if (event.cwd) {
        emit(terminalId, { agentId, sessionId, cwd: event.cwd })
        return
      }
      const seq = st.seq
      void deps.getCwd(terminalId)
        .then((cwd) => {
          if (states.get(terminalId)?.seq !== seq) return // superseded while in flight
          emit(terminalId, { agentId, sessionId, cwd: cwd ?? '' })
        })
        .catch(() => { /* terminal gone: no stamp beats a cwd-less guess */ })
    },

    clear(terminalId) {
      const st = stateFor(terminalId)
      st.seq++
      st.latest = undefined
      emit(terminalId, null)
    },

    latest(terminalId) {
      const latest = states.get(terminalId)?.latest
      if (!latest) return undefined
      return { ...latest }
    },

    drop(terminalId) {
      states.delete(terminalId)
    },
  }
}
