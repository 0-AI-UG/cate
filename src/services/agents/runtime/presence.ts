// =============================================================================
// Agent presence — hook-anchored pid registry, the single source of "an agent
// CLI is alive in this terminal".
//
// The old presence leg scanned each pty's DIRECT CHILDREN for an agent-looking
// comm. That tied detection to process-tree topology, which breaks the moment
// anything detaches the agent from the pty's tree (tmux/screen panes hang off
// the multiplexer's server, setsid/nohup daemonize, …). Hooks don't care about
// topology: every hook post is made BY the agent (in-process plugins) or for
// it (codex's bridge), so the post itself proves the agent exists — and
// carries a pid that leads to it.
//
// Mechanism:
//   - notePost(terminalId, agentId, pid) — on every authenticated hook post.
//     Finds the process whose comm matches the posting agent's names: the
//     posted pid's own, else the nearest below it, else the nearest above
//     it, and registers that pid. The walk must run while the post is in flight (agentHooks awaits
//     notePost before responding).
//   - presenceFor(terminalId, tree) — pure lookup against the scan tick's
//     existing snapshot: registered pid still present with the SAME comm
//     (guards pid reuse) → present. Gone → deregister; that falling edge is
//     what resolves 'finished' and clears the resume stamp downstream.
//
// There is deliberately NO other presence source: an agent whose hooks never
// speak (codex started by its full path, a CLI launched before injection) is
// simply not present — no indicator, no notifications, same as any untracked
// process. Electron-free; shared by the local and remote daemons.
// =============================================================================

import { pidAlive } from '@runtime/data/node'
import { AGENT_DEFS, type AgentId } from '../contract'

/** A process-table snapshot: the terminal service's scan provides it. */
export interface ProcTree {
  nameByPid: Map<number, string>
  childrenByPid: Map<number, number[]>
}

export interface AgentPresence {
  agentId: AgentId | null
  agentPresent: boolean
  /** Pid of the registration that just fell: set only on the falling edge. */
  endedAgentPid?: number
}

export interface AgentPresenceTracker {
  /** Ingest one authenticated hook post's lineage claim. Resolves (and
   *  re-resolves after an agent relaunch) the registered agent pid for the
   *  terminal. Await it before answering the post.
   *  Resolves false when the post came from another agent that runs inside
   *  the registered one (a CLI it called in a command). `session`: the
   *  post's, looked at once; `starts`: it just started. */
  notePost(terminalId: string, agentId: AgentId, pid: number | undefined, session?: { id?: string; starts?: boolean }): Promise<boolean>
  /** Liveness verdict against a process-table snapshot (the scan tick's own).
   *  A registered pid that vanished — or changed comm (pid reuse) — is
   *  deregistered and reads absent: the falling edge. */
  presenceFor(terminalId: string, tree: ProcTree): AgentPresence
  /** The agent whose pid a hook post registered for the terminal, until a
   *  scan sees that pid gone. No liveness check: the post just proved it. */
  registeredAgent(terminalId: string): AgentId | null
  /** Resolves once the terminal's registered agent process is gone, also
   *  after `drop`; one that will not exit is waited for EXIT_WAIT_MS. */
  exited(terminalId: string): Promise<void>
  /** The terminal itself is gone — drop its registration. */
  drop(terminalId: string): void
}

export interface AgentPresenceDeps {
  /** Fresh process-table snapshot for notePost's ancestry walk (the scan
   *  tick's snapshot may predate the posting process). */
  snapshot: () => Promise<ProcTree>
  /** Cheap pid-liveness probe for notePost's fast path (tests inject).
   *  Default: signal 0. */
  isAlive?: (pid: number) => boolean
}

const EXIT_WAIT_MS = 3_000
const EXIT_POLL_MS = 50

interface Registration {
  agentId: AgentId
  pid: number
  /** comm at registration time — presenceFor requires it unchanged, so a
   *  recycled pid can't impersonate the agent. */
  comm: string
  /** What started it, when that posts for it (an npm install's node). */
  root?: number
  /** The sessions its posts and those of agents inside it named. */
  own: Set<string>
  nested: Set<string>
}

/** Invert childrenByPid into child→parent (ProcTree stores only the downward
 *  edges; the walk here goes up). */
function parentMap(tree: ProcTree): Map<number, number> {
  const parent = new Map<number, number>()
  for (const [ppid, kids] of tree.childrenByPid) {
    for (const kid of kids) parent.set(kid, ppid)
  }
  return parent
}

export function createAgentPresenceTracker(deps: AgentPresenceDeps): AgentPresenceTracker {
  const isAlive = deps.isAlive ?? pidAlive
  const registrations = new Map<string, Registration>()

  return {
    async notePost(terminalId, agentId, pid, session) {
      // Reject anything that isn't a plain positive pid: posts are made by
      // processes inside the terminal, so the value is untrusted input (and
      // pid 0 / negatives address process GROUPS in kill()).
      if (pid === undefined || !Number.isInteger(pid) || pid <= 0) return true
      const def = AGENT_DEFS[agentId]
      if (!def) return true

      // Fast path: this terminal's agent is already registered and alive —
      // the common per-tool-call event of a known session needs no snapshot.
      const registered = registrations.get(terminalId)
      const existing = registered && isAlive(registered.pid) ? registered : undefined
      const key = session?.id && `${agentId}\0${session.id}`
      if (existing && !session?.starts) {
        if (key ? existing.own.has(key) : existing.agentId === agentId) return true
        if (key && existing.nested.has(key)) return false
      }

      const tree = await deps.snapshot()
      const parent = parentMap(tree)
      const isAgent = (p: number): boolean => def.matchProcess((tree.nameByPid.get(p) ?? '').toLowerCase())
      // The pid is the agent's own, as a rule; else the nearest one it started
      // (an npm install's node), else the nearest one above it.
      let found: number | undefined
      const below = [pid]
      for (let at = 0; found === undefined && at < below.length; at++) {
        if (isAgent(below[at])) found = below[at]
        else below.push(...(tree.childrenByPid.get(below[at]) ?? []).filter((child) => !below.includes(child)))
      }
      const root = found !== undefined && found !== pid ? { root: pid } : {}
      const visited = new Set<number>()
      for (let p: number | undefined = pid; p !== undefined && !visited.has(p) && found === undefined; p = parent.get(p)) {
        visited.add(p)
        if (isAgent(p)) found = p
      }
      if (found !== undefined) {
        const p = found, comm = tree.nameByPid.get(p)!
        if (existing && p !== existing.pid) {
          const above = new Set<number>()
          for (let up = parent.get(p); up !== undefined && !above.has(up); up = parent.get(up)) above.add(up)
          if (above.has(existing.pid) || (existing.root !== undefined && above.has(existing.root))) {
            if (key) existing.nested.add(key)
            return false
          }
        }
        const registration = p === existing?.pid ? existing : { agentId, pid: p, comm, ...root, own: new Set<string>(), nested: new Set<string>() }
        if (key) {
          registration.own.add(key)
          registration.nested.delete(key)
        }
        registrations.set(terminalId, registration)
        return true
      }
      // No matching process (matcher miss, or the chain died before the
      // snapshot): leave nothing registered — a wrong pid (a shell, a tmux
      // server) would never fall, which is worse than reading absent.
      return true
    },

    presenceFor(terminalId, tree) {
      const reg = registrations.get(terminalId)
      if (!reg) return { agentId: null, agentPresent: false }
      if (tree.nameByPid.get(reg.pid) === reg.comm) {
        return { agentId: reg.agentId, agentPresent: true }
      }
      // The process may have posted after this scan's snapshot was taken.
      // A direct liveness check avoids treating that stale snapshot as a
      // falling edge. A present pid with a different comm still falls below,
      // preserving the pid-reuse guard.
      if (!tree.nameByPid.has(reg.pid) && isAlive(reg.pid)) {
        return { agentId: reg.agentId, agentPresent: true }
      }
      // Pid gone (or recycled under a different comm) — the falling edge.
      // The next agent run re-registers itself through fresh hook posts.
      registrations.delete(terminalId)
      return { agentId: null, agentPresent: false, endedAgentPid: reg.pid }
    },

    registeredAgent: (terminalId) => registrations.get(terminalId)?.agentId ?? null,

    async exited(terminalId) {
      const pid = registrations.get(terminalId)?.pid
      const deadline = Date.now() + EXIT_WAIT_MS
      while (pid !== undefined && isAlive(pid) && Date.now() < deadline) {
        await new Promise((resolve) => setTimeout(resolve, EXIT_POLL_MS))
      }
    },

    drop(terminalId) {
      registrations.delete(terminalId)
    },
  }
}
