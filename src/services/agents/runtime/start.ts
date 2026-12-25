// Starting an agent (`cate.agent.start`): the hook-ready agent CLI for the
// checkout, run in place of a terminal panel's shell (a new panel, or an idle
// one the caller names), in the caller's checkout or a worktree, next to the
// caller unless told where. Once started it is an agent like any other:
// `cate.agent.*` talks to it by its panel. Panels and worktrees come
// through injected ports, since they live in other modules.

import { RpcError } from '@kernel/rpc/contract'
import type { Point } from '@workspace/canvas/contract'
import type { PlaceTarget } from '@workspace/document/contract'
import { AGENT_DEFS, AGENT_LAUNCH, AGENTS, isAgentId, isPromptAttachments, type AgentId, type AgentTypeInfo } from '../contract'
import type { AgentsCore } from './core'
import { evaluateAgentCliHooks, inspectAgentCliHooks, resolveDriverAgent } from './hooks/readiness'

/** Where a new panel goes: an explicit target, or near a panel (on its
 *  canvas when it is a canvas panel or sits on one), at a canvas point. */
export interface AgentPlacement {
  at?: PlaceTarget
  near?: string
  position?: Point
}

/** A launch the terminal service resolves (a registered launch intent). */
export interface AgentTerminalLaunch {
  kind: string
  params: unknown
}

export interface AgentStartPorts {
  terminals: {
    /** A new terminal panel running `launch`; resolves once it is placed.
     *  The session owns asynchronous startup and reports any launch failure.
     *  `titleChosen`: the caller named it, so the agent never retitles it. */
    create(params: { cwd: string; worktreeId?: string; title: string; titleChosen?: boolean; launch: AgentTerminalLaunch; placement: AgentPlacement }): Promise<string>
    /** Restarts an existing terminal panel's PTY with `launch`. */
    relaunch(panelId: string, params: { cwd: string; worktreeId?: string; launch: AgentTerminalLaunch }): Promise<void>
    /** A terminal panel's PTY, or null for a panel that is no terminal.
     *  `busy`: it runs a program other than a shell. */
    state(panelId: string): { alive: boolean; busy: boolean; starting?: boolean } | null
    /** The worktree of the bound area an existing terminal sits in, or a new
     *  one placed there lands in. */
    areaWorktree(target: { panelId: string } | { placement: AgentPlacement }): string | undefined
    /** Looks at what the panel's PTY runs now, for `busy`. */
    refresh(panelId: string): Promise<void>
  }
  worktrees: {
    create(name: string): Promise<{ id: string; path: string }>
    /** Removes a worktree this start created, when the start failed. */
    remove(worktreeId: string): Promise<void>
  }
}

export interface AgentStartArgs {
  /** Absent: the agent's interactive session, waiting for its first prompt. */
  prompt?: string
  /** Files that go with the prompt (then the prompt may be empty). */
  attachments?: string[]
  agentId?: string
  title?: string
  worktreeId?: string
  newWorktree?: string
  /** Terminal: an existing idle terminal panel to run in instead of a new one. */
  terminalPanelId?: string
  /** Default: next to the calling panel. */
  placement?: AgentPlacement
}

export interface AgentStarter {
  /** Starts an agent for `callerPanelId` (undefined for a client); answers
   *  with the panel that hosts it. */
  start(callerPanelId: string | undefined, args: AgentStartArgs): Promise<{ panelId: string; agentId: AgentId }>
  /** Every agent CLI, in registry order. */
  types(): Promise<AgentTypeInfo[]>
  /** Started agents whose CLI process has not shown yet: until then a
   *  started panel is no agent panel to the terminal agents. */
  starting(): Array<{ panelId: string; agentId: AgentId }>
}

/** How long a started agent counts as starting before its CLI is observed. */
const START_GRACE_MS = 60_000
/** How often a start with a prompt checks that its CLI is still coming up. */
const START_CHECK_MS = 500

function fail(code: string): never {
  throw new RpcError('rejected', code)
}

/** Start arguments once validated. */
type StartRequest = Omit<AgentStartArgs, 'agentId'> & { agentId?: AgentId }

export function createAgentStarter(agents: AgentsCore, ports: AgentStartPorts, setup?: { types?(): Promise<AgentTypeInfo[]> }): AgentStarter {
  const pending = new Map<string, { agentId: AgentId; at: number }>()
  /** Still starting: recent, its CLI running (once it exits, the panel goes
   *  on with a shell), its agent not present. */
  const stillStarting = (panelId: string, at: number): boolean => {
    const terminal = ports.terminals.state(panelId)
    return Date.now() - at < START_GRACE_MS
      && (terminal?.starting === true || terminal?.alive === true && terminal.busy)
      && !agents.panels.state(panelId)?.present
  }

  /** The checkout to run in: the asked or area's worktree, else the caller's. */
  const checkoutFor = (callerPanelId: string | undefined, worktreeId: string | undefined): { cwd: string; worktreeId?: string } => {
    if (worktreeId) {
      const cwd = agents.document.worktreePath(worktreeId)
      if (!cwd) fail('worktree-not-registered')
      return { cwd: cwd!, worktreeId }
    }
    const inherited = callerPanelId ? agents.document.panel(callerPanelId)?.worktreeId : undefined
    const cwd = inherited ? agents.document.worktreePath(inherited) : undefined
    return inherited && cwd && cwd !== agents.root ? { cwd, worktreeId: inherited } : { cwd: agents.root }
  }

  /** Refuses reusing a terminal that is the caller's own or is busy. */
  const checkTerminal = async (panelId: string, callerPanelId: string | undefined): Promise<void> => {
    if (panelId === callerPanelId) fail('agent-cannot-replace-caller-terminal')
    await ports.terminals.refresh(panelId)
    const terminal = ports.terminals.state(panelId)
    if (!terminal) fail('terminal-not-found')
    if (terminal!.starting || terminal!.alive && (agents.panels.state(panelId)?.present || terminal!.busy)) fail('terminal-busy')
  }

  /** The hook-ready agent for the checkout (strict for a preference). */
  const chooseAgent = async (agentId: AgentId | undefined, cwd: string): Promise<AgentId> => {
    try {
      const agent = await resolveDriverAgent((dir) => agents.hooks.inspectFolders(dir), cwd, agentId ?? '', {
        fallbackCwd: agents.root,
        hookConfig: agents.settings.agentHookInjection(),
      })
      return agent.id
    } catch (error) {
      return fail(error instanceof Error ? `agent-hooks-not-ready: ${error.message}` : 'agent-hooks-not-ready')
    }
  }

  return {
    async start(callerPanelId, input) {
      agents.trust.requireTrusted()
      const attachments = input.attachments?.length ? input.attachments : undefined
      if (attachments && !isPromptAttachments(attachments)) fail('invalid-attachments')
      const prompt = input.prompt?.trim() ?? (attachments ? '' : undefined)
      if (prompt === '' && !attachments) fail('prompt-required')
      if (prompt?.includes('\0')) fail('invalid-prompt')
      if (input.agentId !== undefined && !isAgentId(input.agentId)) fail('unsupported-agent')
      if (input.worktreeId && input.newWorktree) fail('choose-worktreeId-or-newWorktree')
      const args = input as StartRequest
      if (args.terminalPanelId) await checkTerminal(args.terminalPanelId, callerPanelId)
      const placement = args.placement ?? (callerPanelId ? { near: callerPanelId } : {})

      // The agent is picked before any worktree exists, so a refused start
      // leaves none.
      // An asked worktree goes first, then the area's, then the caller's.
      const worktreeId = args.worktreeId
        ?? ports.terminals.areaWorktree(args.terminalPanelId ? { panelId: args.terminalPanelId } : { placement })
      const existing = args.newWorktree ? null : checkoutFor(callerPanelId, worktreeId)
      const agentId = await chooseAgent(args.agentId, existing?.cwd ?? agents.root)

      const created = args.newWorktree ? await ports.worktrees.create(args.newWorktree) : null
      const checkout = created ? { cwd: created.path, worktreeId: created.id } : existing!
      const launch = { kind: AGENT_LAUNCH.start, params: { agentId } }
      let panelId: string
      try {
        if (args.terminalPanelId) {
          // Reuse the panel, not its shell process: restarting the PTY
          // launches the canonical executable and argv directly.
          await ports.terminals.relaunch(args.terminalPanelId, { ...checkout, launch })
          panelId = args.terminalPanelId
        } else {
          const chosen = args.title?.trim()
          const title = chosen || (prompt ? prompt.replace(/\s+/g, ' ').slice(0, 54) : AGENT_DEFS[agentId].displayName)
          panelId = await ports.terminals.create({ ...checkout, title, ...(chosen ? { titleChosen: true } : {}), launch, placement })
        }
      } catch (error) {
        if (created) await ports.worktrees.remove(created.id).catch(() => {})
        throw error
      }
      const at = Date.now()
      pending.set(panelId, { agentId, at })
      // The first prompt goes out like any other, once the agent can take it.
      // One whose CLI never came up must not go to an agent opened there later.
      if (prompt !== undefined) {
        const { id } = agents.send(panelId, prompt, attachments)
        const check = setInterval(() => {
          if (stillStarting(panelId, at)) return
          clearInterval(check)
          if (!agents.panels.state(panelId)?.present) agents.prompts.withdraw(panelId, id)
        }, START_CHECK_MS)
        check.unref()
      }
      return { panelId, agentId }
    },

    async types() {
      agents.trust.requireTrusted()
      if (setup?.types) return setup.types()
      const states = await inspectAgentCliHooks((dir) => agents.hooks.inspectFolders(dir), agents.root)
      const config = agents.settings.agentHookInjection()
      const ready = new Set(states.filter((state) => evaluateAgentCliHooks(state, config).ready).map((state) => state.agent.id))
      const types = AGENTS.map((agent) => ({ agentId: agent.id, displayName: agent.displayName, ready: ready.has(agent.id) }))
      return types
    },

    starting() {
      const out: Array<{ panelId: string; agentId: AgentId }> = []
      for (const [panelId, { agentId, at }] of pending) {
        if (stillStarting(panelId, at)) out.push({ panelId, agentId })
        else pending.delete(panelId)
      }
      return out
    },
  }
}
