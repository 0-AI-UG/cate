// Terminal agents: an agent CLI in a PTY, observed through injected hooks
// and pid presence. Plugs into the terminal service's extension points (env
// contributors, input/exit/activity observers, launch intents), so terminal
// never imports agents. It owns each terminal panel's resume stamp and
// persists them (`agents/stamps.json`); a restored panel's restore launch
// types the stamped session's resume command back.

import path from 'node:path'
import { createJsonStateFile } from '@kernel/state/node'
import { isRpcError } from '@kernel/rpc/contract'
import { TERMINAL_RESTORE_LAUNCH, type LaunchIntent } from '@services/terminal/contract'
import type { ActivityScan, ProgramStatus, TerminalService } from '@services/terminal/runtime'
import type { PanelRecord } from '@workspace/document/contract'
import {
  AGENT_DEFS,
  AGENT_HOOK_SPECS,
  AGENT_INTERRUPT_INPUT,
  AGENT_LAUNCH,
  agentAttentionNotification,
  agentForLaunchCommand,
  agentLaunchCommand,
  runsAnywhere,
  agentPhase,
  agentPromptInput,
  isAgentId,
  matchAgentDef,
  openTerminalAgent,
  resumeCommandForAgent,
  type AgentBackgroundWork,
  type AgentConversationMessage,
  type AgentHookSpec,
  type AgentId,
  type AgentPhase,
  type AgentSendResult,
  type AgentSession,
  type AgentSessionLocator,
  type AgentStep,
  type AgentSubagent,
  type PanelAgentState,
  type TerminalResumeStamp,
} from '../contract'
import type { AgentsBase, AgentTerminals } from './core'
import { createAgentStatusMachine, type AgentStatusMachine } from './status'
import { AGENT_WAIT_SETTLE_MS } from './settle'
import { createResumeStamps, type ResumeStamps } from './stamps'
import { agentStepWords, createAgentStepLog } from './steps'
import { answerTaken } from './answers'
import { typePrompt } from './promptInput'
import { createConversationResets } from './conversationResets'

/** The part of the terminal service the terminal agents use. */
export type AgentTerminalService = Pick<TerminalService,
  | 'registerEnvContributor'
  | 'registerLaunchIntent'
  | 'onInput'
  | 'onOutput'
  | 'onExit'
  | 'onActivity'
  | 'onProgramStatus'
  | 'write'
  | 'cwd'
  | 'read'
  | 'statuses'
> & {
  /** Whether the program in the PTY enabled bracketed paste. Assumed on when
   *  the service cannot say (every agent TUI enables it). */
  bracketedPaste?(terminalId: string): boolean
  /** Setup cancellation terminates the native login/installer process group. */
  kill?(terminalId: string): void
}

export interface TerminalAgents extends AgentTerminals {
  /** The live terminal of a panel (its most recent PTY). */
  terminalOf(panelId: string): string | null
  /** A panel's PTY exited. */
  onExit(listener: (panelId: string, exitCode: number) => void): () => void
  /** Moving a panel's session to another checkout (`AgentsRuntime`). */
  movable(panelId: string): MovableAgent | null
  move(panelId: string, agent: MovableAgent, checkouts: SessionMove): LaunchIntent
  dispose(): void
}

/** A panel's running agent, which goes along to another checkout. */
export interface MovableAgent {
  agentId: AgentId
  agentName: string
  /** At its prompt: moving it interrupts nothing. */
  ready: boolean
  /** Its session continues there. Without one (no turn yet, or Cate does not
   *  know it) the agent starts anew. */
  resumes: boolean
}

export interface TerminalAgentsOptions {
  /** `agents/stamps.json`: each terminal panel's resume stamp. */
  stampsFile: string
  /** The environment the agent CLIs run with. */
  env(): NodeJS.ProcessEnv
}

/** The checkouts a session moved between. */
interface SessionMove { from: string; to: string }

/** A stamp with the panel checkout it was taken in: a panel moved to another
 *  checkout does not resume it, unless its session was moved along. `moved`:
 *  it was, and no turn ran since the one in `from`. */
type StoredStamp = TerminalResumeStamp & { binding: string; moved?: SessionMove }
type StampsFile = Record<string, StoredStamp>

/** Told with the first prompt after a move: the conversation is full of paths
 *  in the old checkout. */
const movedSessionNote = ({ from, to }: SessionMove): string =>
  `This session was moved to another checkout of the repository. It worked in ${from} and now works in ${to}. Read and edit files only under ${to}; earlier paths under ${from} refer to the old checkout, whose uncommitted changes are not here.`

const bindingOf = (record: PanelRecord | undefined): string =>
  JSON.stringify([record?.worktreeId ?? null, typeof record?.fields.cwd === 'string' ? record.fields.cwd : null])

function normalizeStamps(parsed: unknown): StampsFile {
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
  const out: StampsFile = {}
  for (const [panelId, value] of Object.entries(parsed as Record<string, unknown>)) {
    const stamp = value as Partial<StoredStamp> | null
    if (!stamp || !isAgentId(stamp.agentId) || typeof stamp.sessionId !== 'string' || typeof stamp.cwd !== 'string' || typeof stamp.binding !== 'string') continue
    out[panelId] = {
      agentId: stamp.agentId,
      sessionId: stamp.sessionId,
      cwd: stamp.cwd,
      binding: stamp.binding,
      ...(typeof stamp.moved?.from === 'string' && typeof stamp.moved.to === 'string' ? { moved: { from: stamp.moved.from, to: stamp.moved.to } } : {}),
    }
  }
  return out
}

interface TerminalInfo {
  panelId: string | null
  cwd: string
  /** Could take a prompt at the last scan. */
  receivable?: boolean
  /** The move of its session, until its agent was told. */
  moved?: SessionMove
}

/** How long a sent prompt has to start a turn before the send reports it was
 *  not taken: the CLI showed a dialog that the Enter answered instead, or the
 *  text went to something else on the screen. */
const SUBMIT_CONFIRM_MS = 10_000
/** How long a CLI's own declaration and its hooks must disagree, with nothing
 *  new from either, before the declaration stands. Hooks follow within 0.5s. */
export const DECLARED_MS = 2_000
/** How long connected editors may take to save before a prompt goes. */
const CONTEXT_FLUSH_MS = 3_000
/** An agent that reports as it opens but has not by this many looks is not
 *  confirmed, and the person is told: it may just have been slow. */
const UNCONFIRMED_LOOKS = 2
/** How soon after its key an interrupted turn has ended. */
const INTERRUPT_TAKEN_MS = 1_000
/** How often the agents an agent started are looked at while it is at its
 *  prompt and they work. */
const WORKERS_MS = 1_000

export function createTerminalAgents(agents: AgentsBase, terminal: AgentTerminalService, options: TerminalAgentsOptions): TerminalAgents {
  const { hooks, presence, promptContext, document, notifications } = agents
  const terminals = new Map<string, TerminalInfo>()
  /** Settles once the agent a moved session ran in is gone, by panel. */
  const leaving = new Map<string, Promise<void>>()
  let disposed = false
  const panelTerminal = new Map<string, string>()
  const stampsFile = createJsonStateFile<StampsFile>({ file: options.stampsFile, defaults: {}, normalize: normalizeStamps })
  stampsFile.load()
  // Stamps of panels the document no longer has go at startup.
  stampsFile.update((all) => Object.fromEntries(Object.entries(all).filter(([panelId]) => document.panel(panelId))))
  const changeListeners = new Set<(panelId: string) => void>()
  const exitListeners = new Set<(panelId: string, exitCode: number) => void>()
  const stepListeners = new Set<(panelId: string, step: AgentStep, subagentId?: string) => void>()
  const steps = createAgentStepLog((terminalId, step, subagentId) => {
    const panelId = panelOf(terminalId)
    if (!panelId) return
    for (const listener of stepListeners) {
      try { listener(panelId, step, subagentId) } catch { /* a subscriber must not break the others */ }
    }
  })
  const resetListeners = new Set<(panelId: string) => void>()
  const resets = createConversationResets((terminalId) => {
    const panelId = panelOf(terminalId)
    if (panelId) {
      promptContext.reset(panelId)
      for (const listener of changeListeners) listener(panelId)
      for (const listener of resetListeners) listener(panelId)
    }
  })
  /** The agent a hook came from in each terminal since its agent started. */
  const hookAgent = new Map<string, AgentId>()
  /** What the CLI in each terminal last declared (Claude Code, Codex, Pi). */
  const declared = new Map<string, { state: ProgramStatus['state']; timer?: ReturnType<typeof setTimeout> }>()
  /** Attachments consumed with the next native context injection. */
  const attachmentContext = new Map<string, string>()
  /** Whether Cate's hooks are installed for an agent none came from yet,
   *  looked at again until one does. `looks`: how often in a row they were. */
  const hookFiles = new Map<string, { agentId: AgentId; installed: boolean | null; outside?: boolean; looks: number; checkedAt: number }>()

  const panelOf = (terminalId: string): string | null => terminals.get(terminalId)?.panelId ?? null
  /** Panels with prompts on their way (prompts.ts). */
  const promptsPending = new Set<string>()
  const changed = (terminalId: string): void => {
    const panelId = panelOf(terminalId)
    if (!panelId) return
    resets.observe(terminalId, sessionOf(panelId, terminalId))
    for (const listener of changeListeners) listener(panelId)
    if (turnOver.has(terminalId) && !pendingAttention.has(terminalId) && phaseOf(panelId) === 'attention') announce(terminalId)
  }

  /** Attention notifications wait as long as clients wait to show a wait
   *  (settle.ts): one whose wait a turn ends within that time never goes. */
  const pendingAttention = new Map<string, ReturnType<typeof setTimeout>>()
  /** Terminals whose agent's turn ended and nobody was told yet: what it
   *  started still runs, or the wait has not lasted. */
  const turnOver = new Set<string>()
  const phaseOf = (panelId: string): AgentPhase | null => agentPhase(state(panelId) ?? undefined)
  /** Tells the person what the agent asks (`permission`), or that its turn is
   *  over, once that has lasted. */
  const announce = (terminalId: string, permission?: string): void => {
    clearTimeout(pendingAttention.get(terminalId))
    const timer = setTimeout(async () => {
      // A turn's end is told only when nothing the agent started still runs.
      if (permission === undefined) await lookAtWorkers(terminalId)
      if (disposed || pendingAttention.get(terminalId) !== timer) return
      pendingAttention.delete(terminalId)
      const panelId = panelOf(terminalId)
      if (!panelId || status.status(terminalId) !== 'waitingForInput') return
      const phase = phaseOf(panelId)
      if (permission !== undefined) {
        // Answered meanwhile.
        if (phase !== 'blocked') return
      } else {
        // `changed` announces it when that is over.
        if (phase === 'running' || phase === 'blocked') return
        turnOver.delete(terminalId)
      }
      const agentId = status.agentId(terminalId)
      notifications.publish(agentAttentionNotification({
        panelId,
        agentName: agentId ? AGENT_DEFS[agentId].displayName : null,
        permission,
      }))
    }, AGENT_WAIT_SETTLE_MS)
    pendingAttention.set(terminalId, timer)
  }

  /** The agents an agent at its prompt started that still work, by terminal:
   *  those the CLI names, from the moment its turn ends, and those in its
   *  session store, which every CLI has but may write late. Looked at when the
   *  turn ends, and on until none works. */
  const workers = new Map<string, { working: AgentBackgroundWork[]; timer?: ReturnType<typeof setTimeout> }>()
  const dropWorkers = (terminalId: string): void => {
    clearTimeout(workers.get(terminalId)?.timer)
    workers.delete(terminalId)
  }
  const named = (terminalId: string): AgentBackgroundWork[] => workOf(terminalId, 'agent', status.agents(terminalId))
  const lookAtWorkers = async (terminalId: string): Promise<void> => {
    const panelId = panelOf(terminalId)
    if (disposed || !panelId || status.status(terminalId) !== 'waitingForInput') return
    const before = workers.get(terminalId)
    clearTimeout(before?.timer)
    const look: { working: AgentBackgroundWork[]; timer?: ReturnType<typeof setTimeout> } = { working: before?.working ?? named(terminalId) }
    workers.set(terminalId, look)
    // A store that cannot be read right now says nothing new.
    const found = await subagentsOf(panelId).catch(() => null)
    if (disposed || workers.get(terminalId) !== look) return
    const working = !found ? look.working : [
      ...found.flatMap(({ id, title, startedAt, finished }): AgentBackgroundWork[] => finished ? [] : [{ id, kind: 'agent', title, startedAt }]),
      ...named(terminalId).filter(({ id }) => !found.some((one) => one.id === id)),
    ]
    if (working.length) {
      look.timer = setTimeout(() => { void lookAtWorkers(terminalId) }, WORKERS_MS)
      look.timer.unref?.()
    }
    if (JSON.stringify(working) === JSON.stringify(look.working)) return
    look.working = working
    changed(terminalId)
  }

  const status: AgentStatusMachine = createAgentStatusMachine((change) => {
    const { terminalId, attention } = change
    if (change.status !== 'waitingForInput') {
      turnOver.delete(terminalId)
      dropWorkers(terminalId)
    }
    clearTimeout(pendingAttention.get(terminalId))
    pendingAttention.delete(terminalId)
    if (attention && attention.permission === undefined) turnOver.add(terminalId)
    if (attention && panelOf(terminalId)) announce(terminalId, attention.permission)
    // First, so the end of a turn never shows without what still works.
    void lookAtWorkers(terminalId)
    changed(terminalId)
  })

  const stamps: ResumeStamps = createResumeStamps({
    getCwd: (terminalId) => terminal.cwd(terminalId),
    emit(terminalId, stamp) {
      const panelId = panelOf(terminalId)
      if (!panelId) return
      stampsFile.update((all) => {
        const { [panelId]: _previous, ...rest } = all
        return stamp ? { ...rest, [panelId]: { ...stamp, binding: bindingOf(document.panel(panelId)) } } : rest
      })
      changed(terminalId)
    },
  })

  /** Every supported transport consumes through the same callback, only
   *  when the hook actually asks for its payload (not on turn-start). */
  const registerPromptContext = (terminalId: string): void => {
    hooks.setPromptContext(terminalId, async (agentId, sessionId) => {
      const panelId = panelOf(terminalId)
      if (!panelId) return null
      if (sessionId) resets.observe(terminalId, { agentId, sessionId })
      const info = terminals.get(terminalId)
      const moved = info?.moved && info.moved.from !== info.moved.to ? movedSessionNote(info.moved) : null
      if (info) info.moved = undefined
      const attachments = attachmentContext.get(terminalId)
      attachmentContext.delete(terminalId)
      const relations = await promptContext.consume(panelId)
      return [moved, relations, attachments].filter(Boolean).join('\n\n') || null
    })
  }

  const forget = (terminalId: string): void => {
    steps.drop(terminalId)
    resets.drop(terminalId)
    clearTimeout(pendingAttention.get(terminalId))
    pendingAttention.delete(terminalId)
    turnOver.delete(terminalId)
    dropWorkers(terminalId)
    const info = terminals.get(terminalId)
    presence.drop(terminalId)
    hooks.forgetTerminal(terminalId)
    hooks.unregisterChangeTerminal(terminalId)
    status.forget(terminalId)
    stamps.drop(terminalId)
    attachmentContext.delete(terminalId)
    hookAgent.delete(terminalId)
    forgetDeclared(terminalId)
    hookFiles.delete(terminalId)
    terminals.delete(terminalId)
    if (info?.panelId && panelTerminal.get(info.panelId) === terminalId) {
      // The panel keeps its stamp for restore; only the live link goes.
      panelTerminal.delete(info.panelId)
      for (const listener of changeListeners) listener(info.panelId)
    }
  }

  const offs: Array<() => void> = []

  offs.push(terminal.registerEnvContributor(async (spawn) => {
    const cwd = spawn.cwd
    // A command that handed its panel to a shell must not resume on restore.
    if (spawn.continueFrom && spawn.panelId) {
      stampsFile.update((all) => {
        const { [spawn.panelId!]: _previous, ...rest } = all
        return rest
      })
    }
    const launched = spawn.launch?.kind === AGENT_LAUNCH.start && isAgentId((spawn.launch.params as { agentId?: unknown })?.agentId)
      ? AGENT_DEFS[(spawn.launch.params as { agentId: AgentId }).agentId]
      : agentForLaunchCommand(spawn.executable)
    const saved = spawn.panelId ? stampsFile.get()[spawn.panelId] : undefined
    const restored = spawn.launch?.kind === TERMINAL_RESTORE_LAUNCH.kind && saved
      && saved.binding === bindingOf(document.panel(spawn.panelId!)) ? saved : undefined
    terminals.set(spawn.terminalId, { panelId: spawn.panelId, cwd, moved: restored?.moved })
    if (spawn.panelId) panelTerminal.set(spawn.panelId, spawn.terminalId)
    hooks.registerChangeTerminal(spawn.terminalId, { cwd, panelId: spawn.panelId ?? undefined })
    const config = agents.settings.agentHookInjection()
    // A worktree checkout's agent folders may exist only in the base checkout.
    const baseCwd = cwd === agents.root ? undefined : agents.root
    const env = await hooks.envForPty(spawn.terminalId, { ...spawn.env }, config, cwd, baseCwd, launched?.id)
    await hooks.prepareWorkspace(cwd, config, baseCwd, launched?.id)
    registerPromptContext(spawn.terminalId)
    return env
  }))

  // A started agent opens its interactive session; its first prompt goes
  // through the prompts like any other (prompts.ts).
  offs.push(terminal.registerLaunchIntent(AGENT_LAUNCH.start, (params) => {
    const { agentId } = (params ?? {}) as { agentId?: unknown }
    if (!isAgentId(agentId)) throw new Error('Invalid agent launch')
    return { command: agentLaunchCommand(agentId) }
  }))

  // A restored terminal panel types its stamped session's resume command,
  // unless the panel moved to another checkout since without its session. A
  // moved one waits for its old process: two must not write one session.
  offs.push(terminal.registerLaunchIntent(TERMINAL_RESTORE_LAUNCH.kind, async (_params, { panelId }) => {
    if (panelId) await leaving.get(panelId)
    const stamp = panelId ? stampsFile.get()[panelId] : undefined
    if (!stamp || stamp.binding !== bindingOf(document.panel(panelId!))) return {}
    if (stamp.moved) {
      try {
        await hooks.relocateSession(stamp.agentId, stamp.sessionId, stamp.moved.to, options.env())
      } catch (error) {
        if (isRpcError(error, 'untrusted')) throw error
        // Resumed now it would work in the old checkout. The stamp stays, so
        // the panel's next restore tries again.
        const agentName = AGENT_DEFS[stamp.agentId].displayName
        notifications.publish({
          kind: 'runtime.warning', panelId: panelId!, title: `${agentName} could not move to the other worktree`,
          body: `Its session ${stamp.sessionId} is kept. ${error instanceof Error ? error.message : String(error)}`,
        })
        return {}
      }
    }
    const command = resumeCommandForAgent(stamp.agentId, stamp.sessionId, stamp.moved !== undefined)
    return command ? { input: command } : {}
  }))

  /** What its agent's Cate code takes from Cate; the rest is typed. */
  const takes = (terminalId: string): AgentHookSpec['takes'] => {
    const agentId = status.agentId(terminalId)
    return agentId ? AGENT_HOOK_SPECS[agentId].takes : undefined
  }
  /** Terminals an answer is on its way to for the person. */
  const answering = new Set<string>()

  offs.push(hooks.onToolUse((terminalId, use) => steps.use(terminalId, use, terminals.get(terminalId)?.cwd ?? null)))

  offs.push(terminal.onExit((terminalId, exitCode) => {
    const panelId = panelOf(terminalId)
    forget(terminalId)
    if (panelId) for (const listener of exitListeners) listener(panelId, exitCode)
  }))

  offs.push(terminal.onActivity((scan) => {
    const info = terminals.get(scan.terminalId)
    const hook = presence.presenceFor(scan.terminalId, scan.tree)
    if (hook.endedAgentPid !== undefined) {
      if (info) info.moved = undefined
      hookAgent.delete(scan.terminalId)
      forgetDeclared(scan.terminalId)
      hookFiles.delete(scan.terminalId)
      stamps.clear(scan.terminalId)
    }
    // One rule for every agent CLI: open from launch, not from its first
    // prompt's hook.
    const opened = openTerminalAgent(scan.activity, hook.agentId, hook.agentPresent)
    const agentId = opened?.id ?? hook.agentId
    const wasPresent = status.present(scan.terminalId)
    status.notePresence(scan.terminalId, hook.agentPresent || opened !== null, !hook.agentPresent, agentId, bootsSilently(scan.terminalId, agentId), scan.readsInput)
    if (hook.endedAgentPid !== undefined || (wasPresent && !status.present(scan.terminalId))) {
      hooks.changeAgentGone(scan.terminalId)
      steps.drop(scan.terminalId)
    }
    if (status.present(scan.terminalId) && agentId && hookAgent.get(scan.terminalId) !== agentId) hooksMissing(scan.terminalId, agentId)
    // An agent can come to take a prompt without a status change (a resume).
    const receivable = status.canReceivePrompt(scan.terminalId)
    if (wasPresent !== status.present(scan.terminalId) || (info && info.receivable !== receivable)) {
      if (info) info.receivable = receivable
      changed(scan.terminalId)
    }
  }))

  /** Hooks can miss the end of a turn, a question or its answer. What the CLI
   *  declares then stands, once the two have disagreed for a while. */
  const checkDeclared = (terminalId: string): void => {
    const said = declared.get(terminalId)
    if (!said) return
    clearTimeout(said.timer)
    if (!status.contradicts(terminalId, said.state)) return
    said.timer = setTimeout(() => {
      const agentId = status.agentId(terminalId)
      const event = agentId && declared.get(terminalId) === said && status.contradicts(terminalId, said.state)
      if (event) hooks.report(terminalId, agentId, event)
    }, DECLARED_MS)
    said.timer.unref?.()
  }
  const forgetDeclared = (terminalId: string): void => {
    clearTimeout(declared.get(terminalId)?.timer)
    declared.delete(terminalId)
  }

  offs.push(terminal.onProgramStatus((terminalId, { state, app }) => {
    // Another program in the terminal says nothing about the agent. One that
    // just opened may not be seen yet.
    const agentId = status.agentId(terminalId)
    if (app !== agentId && (agentId || !Object.hasOwn(AGENT_DEFS, app ?? ''))) return
    // The first word on how a turn ended: Codex goes from done to idle on a key.
    const before = declared.get(terminalId)?.state
    if (state === 'idle' && (before === 'done' || before === 'error')) return
    forgetDeclared(terminalId)
    declared.set(terminalId, { state })
    checkDeclared(terminalId)
  }))

  offs.push(hooks.subscribe((event) => {
    const panelId = panelOf(event.terminalId)
    if (!panelId) return
    resets.note(event)
    // A hook post that registered the agent's pid proves it present now, not
    // at the next activity scan; the falling edge still comes from scans.
    const registered = presence.registeredAgent(event.terminalId)
    if (registered && !status.present(event.terminalId)) status.notePresence(event.terminalId, true, false, registered)
    if (event.kind === 'session-title') {
      if (event.title && event.sessionId) document.setTitleFromAgent(panelId, event.title)
      return
    }
    if (hookAgent.get(event.terminalId) !== event.agentId) {
      hookAgent.set(event.terminalId, event.agentId)
      changed(event.terminalId)
    }
    if (event.state) {
      const missed = status.contradicts(event.terminalId, event.state)
      if (missed) hooks.report(event.terminalId, event.agentId, missed)
      return
    }
    stamps.ingest(event)
    const did = status.noteHookEvent(event)
    checkDeclared(event.terminalId)
    if (event.subagent?.done) steps.settleSubagent(event.terminalId, event.subagent.id)
    steps.settle(event.terminalId, status.runningCalls(event.terminalId))
    if (event.subagent?.started || event.subagent?.done) void lookAtWorkers(event.terminalId)
    if (did) changed(event.terminalId)
  }))

  offs.push(document.onChange(() => {
    for (const terminalId of terminals.keys()) changed(terminalId)
  }))

  const liveTerminal = (panelId: string): string | null => {
    const terminalId = panelTerminal.get(panelId)
    return terminalId && terminals.has(terminalId) ? terminalId : null
  }

  const sessionOf = (panelId: string, terminalId: string | null): AgentSession | null => {
    const latest = terminalId ? stamps.latest(terminalId) : undefined
    const record = document.panel(panelId)
    const worktreeId = record?.worktreeId
    if (latest) {
      return {
        agentId: latest.agentId,
        sessionId: latest.sessionId,
        cwd: latest.cwd ?? terminals.get(terminalId!)?.cwd ?? agents.root,
        ...(worktreeId ? { worktreeId } : {}),
      }
    }
    const stamp = stampsFile.get()[panelId]
    return stamp
      ? {
          agentId: stamp.agentId,
          sessionId: stamp.sessionId,
          cwd: stamp.cwd || agents.root,
          ...(worktreeId ? { worktreeId } : {}),
        }
      : null
  }

  /** The agent sends no hook until its first prompt, and its hook files are
   *  installed, so a prompt it takes is reported. One that reports as it
   *  opens is waited for: until then it may show a dialog. */
  const bootsSilently = (terminalId: string, agentId: AgentId | null): boolean => {
    const files = hookFiles.get(terminalId)
    return !!agentId && !AGENT_HOOK_SPECS[agentId].reportsAtLaunch && files?.agentId === agentId && files.installed === true
  }

  /** Whether the terminal's shell has left the checkout it opened in
   *  (`cd elsewhere && opencode`). Its hooks are only in the checkout, so
   *  an agent started outside it cannot report. */
  const runsOutside = async (terminalId: string, checkout: string): Promise<boolean> => {
    const cwd = await terminal.cwd(terminalId).catch(() => null)
    if (!cwd) return false
    const relative = path.relative(checkout, cwd)
    return relative.startsWith('..') || path.isAbsolute(relative)
  }

  /** An agent no hook came from, whose hook files are not installed in the
   *  terminal's checkout. Unknown until inspected (not missing). */
  const hooksMissing = (terminalId: string, agentId: AgentId): boolean => {
    if (hookAgent.get(terminalId) === agentId) return false
    const cached = hookFiles.get(terminalId)
    const files = cached?.agentId === agentId ? cached : undefined
    // A prompt waits for the answer: ask again soon.
    const recheckMs = promptsPending.has(panelOf(terminalId) ?? '') ? 3_000 : 15_000
    if (files && Date.now() - files.checkedAt < recheckMs) return files.installed === false
    const cwd = terminals.get(terminalId)?.cwd
    if (!cwd) return false
    // Never a second check while one runs, however slow the CLI answers.
    const entry = { installed: null, looks: 0, ...files, agentId, checkedAt: Infinity }
    hookFiles.set(terminalId, entry)
    void (runsAnywhere(agentId) ? Promise.resolve(false) : runsOutside(terminalId, cwd)).then(async (outside) => {
      const installed = !outside && await hooks.hooksInstalled(cwd, agentId, terminalId)
      if (hookFiles.get(terminalId) !== entry || hookAgent.get(terminalId) === agentId) return
      entry.installed = installed
      entry.outside = outside
      entry.looks = installed ? entry.looks + 1 : 0
      if (files?.installed !== installed || files?.outside !== outside || entry.looks === UNCONFIRMED_LOOKS) changed(terminalId)
    }).catch(() => {}).finally(() => { entry.checkedAt = Date.now() })
    return entry.installed === false
  }

  /** The panel state's hooks issue (`agentHooksIssue`) of a present agent. */
  const hooksIssue = (terminalId: string, agentId: AgentId): Pick<PanelAgentState, 'hooksMissing' | 'hooksOutside' | 'hooksUnconfirmed'> => {
    const missing = hooksMissing(terminalId, agentId)
    const files = hookAgent.get(terminalId) === agentId ? undefined : hookFiles.get(terminalId)
    if (files?.outside) return { hooksOutside: true }
    if (missing) return { hooksMissing: true }
    return files && AGENT_HOOK_SPECS[agentId].reportsAtLaunch && files.looks >= UNCONFIRMED_LOOKS ? { hooksUnconfirmed: true } : {}
  }

  const workOf = (terminalId: string, kind: AgentBackgroundWork['kind'], work: ReturnType<AgentStatusMachine['background']>): AgentBackgroundWork[] => {
    const cwd = terminals.get(terminalId)?.cwd ?? null
    return work.map(({ id, name, input, startedAt }) => {
      const { tool, subject, description } = agentStepWords({ name, input, output: undefined }, cwd)
      return { id, kind, title: description ?? subject ?? tool, startedAt }
    })
  }

  const backgroundOf = (terminalId: string): Pick<PanelAgentState, 'background'> => {
    const background = workOf(terminalId, 'command', status.background(terminalId)).concat(workers.get(terminalId)?.working ?? []).sort((a, b) => Date.parse(a.startedAt) - Date.parse(b.startedAt))
    return background.length ? { background } : {}
  }

  const activityOf = (terminalId: string): Pick<PanelAgentState, 'activity'> => {
    const activity = status.activity(terminalId)
    if (!activity) return {}
    if (activity.kind !== 'tool') return { activity }
    const { tool, subject } = agentStepWords({ name: activity.name, input: activity.input, output: undefined }, terminals.get(terminalId)?.cwd ?? null)
    return { activity: { kind: 'tool', tool, ...(subject ? { subject } : {}) } }
  }

  const state = (panelId: string): PanelAgentState | null => {
    const terminalId = liveTerminal(panelId)
    if (!terminalId) return null
    const current = status.status(terminalId)
    const present = status.present(terminalId)
    if (current === 'notRunning' && !present) return null
    const agentId = status.agentId(terminalId)
    const def = agentId ? AGENT_DEFS[agentId] : null
    const agentName = present && def ? def.displayName : null
    const issue = present && agentId ? hooksIssue(terminalId, agentId) : {}
    return {
      panelId,
      agentId,
      agentName,
      // The agent id outlives the process; the label goes once it exits so
      // the panel shows the terminal again, the status stays.
      label: agentName,
      contextPending: present && !!def && !issue.hooksMissing && !issue.hooksOutside && promptContext.pending(panelId),
      // Starting with a prompt on its way: it works from the start, unless
      // its hooks hold the prompt back.
      status: current === 'notRunning' && present && promptsPending.has(panelId) && !Object.keys(issue).length ? 'running' : current,
      present,
      ...(present ? { ...activityOf(terminalId), ...backgroundOf(terminalId) } : {}),
      canReceivePrompt: status.canReceivePrompt(terminalId),
      session: sessionOf(panelId, terminalId),
      ...issue,
    }
  }

  /** Where the conversation of the panel's agent is, or of one it started. */
  const locatorOf = async (panelId: string, subagentId?: string): Promise<AgentSessionLocator | null> => {
    const terminalId = liveTerminal(panelId)
    const session = sessionOf(panelId, terminalId)
    if (!session?.agentId) return null
    const locator = { ...stamps.latest(terminalId ?? ''), agentId: session.agentId, sessionId: session.sessionId, cwd: session.cwd }
    return subagentId === undefined ? locator : hooks.subagentSession(locator, subagentId)
  }

  /** The agents the panel's agent started, each with whether it ended. */
  const subagentsOf = async (panelId: string): Promise<AgentSubagent[]> => {
    const locator = await locatorOf(panelId)
    const terminalId = liveTerminal(panelId)
    const found = locator ? await hooks.readSubagents(locator) : []
    const over = !terminalId || (status.canReceivePrompt(terminalId) && !!locator && AGENT_HOOK_SPECS[locator.agentId].agentsEndWithTurn === true)
    return found.map((subagent) => subagent.finished || (!over && !status.subagentEnded(terminalId, subagent.id, Date.parse(subagent.startedAt)))
      ? subagent : { ...subagent, finished: true })
  }

  const inputOf = (terminalId: string) => ({
    write: (data: string) => terminal.write(terminalId, data),
    onOutput: (listener: () => void) => terminal.onOutput((id) => { if (id === terminalId) listener() }),
  })

  const interrupt = async (terminalId: string, agentId: AgentId): Promise<AgentSendResult> => {
    const interrupts = AGENT_HOOK_SPECS[agentId].takes?.interrupts
    const command = () => hooks.command(terminalId, { kind: 'interrupt', sessionId: stamps.latest(terminalId)?.sessionId })
    if (interrupts === true) return await command() ? { ok: true } : { ok: false, error: 'The agent did not take the interrupt. Look at its terminal.' }
    const stops = status.interruptible(terminalId)
    let ended = false
    const off = hooks.subscribe((event) => { if (event.terminalId === terminalId && event.kind === 'turn-end') ended = true })
    // As the person would.
    for (const key of AGENT_DEFS[agentId].interruptKeys) terminal.write(terminalId, AGENT_INTERRUPT_INPUT[key])
    setTimeout(() => {
      off()
      // The key went to something else on the screen.
      if (interrupts && stops && !ended && !disposed && status.interruptible(terminalId) === 'turn') void command()
    }, INTERRUPT_TAKEN_MS).unref?.()
    return { ok: true }
  }

  const submit = async (panelId: string, prompt: string): Promise<boolean> => {
    const terminalId = liveTerminal(panelId)
    if (!terminalId) return false
    try {
      await typePrompt(inputOf(terminalId), prompt, terminal.bracketedPaste?.(terminalId) ?? true)
      return true
    } catch {
      return false
    }
  }

  /** Resolves true when the terminal's agent takes a prompt within
   *  SUBMIT_CONFIRM_MS, false otherwise. */
  const nextTurnStart = (terminalId: string): Promise<boolean> => new Promise((resolve) => {
    const done = (started: boolean): void => {
      clearTimeout(timer)
      off()
      resolve(started)
    }
    const off = hooks.subscribe((event) => {
      if (event.terminalId === terminalId && event.kind === 'turn-start' && !event.automatic) done(true)
    })
    const timer = setTimeout(() => done(false), SUBMIT_CONFIRM_MS)
  })

  return {
    state,
    panelIds: () => panelTerminal.keys(),
    notePromptsPending(panelId, pending) {
      if (pending === promptsPending.has(panelId)) return
      if (pending) promptsPending.add(panelId)
      else promptsPending.delete(panelId)
      const terminalId = liveTerminal(panelId)
      if (terminalId) changed(terminalId)
    },
    async send(panelId, prompt, attachments = [], anyway = false): Promise<AgentSendResult> {
      const terminalId = liveTerminal(panelId)
      if (!terminalId || !status.present(terminalId)) return { ok: false, error: 'agent-not-running' }
      const ready = (): boolean => status.canReceivePrompt(terminalId) || (anyway && status.takesTyping(terminalId))
      if (!ready()) return { ok: false, error: 'agent-busy' }
      const command = attachments.length === 0 && prompt.trimStart().startsWith('/')
      const input = agentPromptInput(status.agentId(terminalId), prompt, attachments)
      // The native hook selects and consumes context when it injects it.
      // An editor that does not answer must not hold the prompt.
      await Promise.race([
        agents.promptContext.flush(panelId).catch(() => {}),
        new Promise<void>((resolve) => { setTimeout(resolve, CONTEXT_FLUSH_MS).unref() }),
      ])
      if (liveTerminal(panelId) !== terminalId || !ready()) return { ok: false, error: 'agent-busy' }
      // Delivered means a turn started: a prompt typed into a dialog the CLI
      // opened after its last turn is lost without one. A slash command is
      // the CLI's own and may start none (`/compact`, `/clear`).
      const started = command ? Promise.resolve(true) : nextTurnStart(terminalId)
      if (input.context) attachmentContext.set(terminalId, input.context)
      const sessionId = takes(terminalId)?.prompts && sessionOf(panelId, terminalId)?.sessionId
      const sent = command || !sessionId ? submit(panelId, input.text)
        : hooks.command(terminalId, { kind: 'prompt', text: input.text.trim(), sessionId })
      const result: AgentSendResult = !await sent ? { ok: false, error: 'agent-panel-unavailable' }
        : await started ? { ok: true }
        : { ok: false, error: 'agent-prompt-not-taken: the agent started no turn; it may be showing a dialog. Check its screen with cate terminal read', typed: true }
      // Not taken: the attachments do not go with a later prompt.
      if (!result.ok && input.context && attachmentContext.get(terminalId) === input.context) {
        attachmentContext.delete(terminalId)
      }
      return result
    },
    async conversation(panelId, log, subagentId): Promise<{ session: AgentSession; messages: AgentConversationMessage[] } | null> {
      const session = sessionOf(panelId, liveTerminal(panelId))
      const locator = await locatorOf(panelId, subagentId)
      const messages = locator && await hooks.readConversation(locator, log)
      return session && messages ? { session, messages } : null
    },
    async conversationStamp(panelId, subagentId) {
      const locator = await locatorOf(panelId, subagentId)
      return locator && hooks.conversationStamp(locator)
    },
    subagents: subagentsOf,
    async image(panelId, id, subagentId) {
      const locator = await locatorOf(panelId, subagentId)
      return locator && hooks.readImage(locator, id)
    },
    async interrupt(panelId): Promise<AgentSendResult> {
      const terminalId = liveTerminal(panelId)
      const agentId = terminalId ? status.agentId(terminalId) : null
      if (!terminalId || !agentId || !status.present(terminalId)) return { ok: false, error: 'agent-not-running' }
      return interrupt(terminalId, agentId)
    },
    ask(panelId) {
      const terminalId = liveTerminal(panelId)
      return terminalId && !answering.has(terminalId) ? status.ask(terminalId) : null
    },
    async answer(panelId, askId, answer): Promise<AgentSendResult> {
      const terminalId = liveTerminal(panelId)
      const agentId = terminalId ? status.agentId(terminalId) : null
      const ask = terminalId ? status.ask(terminalId) : null
      if (!terminalId || !agentId || ask?.id !== askId || answering.has(terminalId)) {
        return { ok: false, error: 'The agent does not ask this any more, or it is being answered in its terminal.' }
      }
      answering.add(terminalId)
      changed(terminalId)
      try {
        const asked = {
          open: () => liveTerminal(panelId) === terminalId && status.openAsk(terminalId) === askId,
          running: () => liveTerminal(panelId) === terminalId && status.interruptible(terminalId) !== null,
        }
        return await hooks.command(terminalId, { kind: 'answer', answer }, askId) ? await answerTaken(asked, answer)
          : { ok: false, error: 'The agent did not take the answer. Look at its terminal.' }
      } catch {
        return { ok: false, error: 'agent-panel-unavailable' }
      } finally {
        answering.delete(terminalId)
        changed(terminalId)
      }
    },
    interruptible(panelId) {
      const terminalId = liveTerminal(panelId)
      return terminalId ? status.interruptible(terminalId) : null
    },
    onChange(listener) {
      changeListeners.add(listener)
      return () => { changeListeners.delete(listener) }
    },
    terminalOf: liveTerminal,
    onStep(listener) {
      stepListeners.add(listener)
      return () => { stepListeners.delete(listener) }
    },
    onConversationReset(listener) {
      resetListeners.add(listener)
      return () => { resetListeners.delete(listener) }
    },
    movable(panelId) {
      const current = state(panelId)
      if (!current?.present || !current.agentId) return null
      const stamp = stampsFile.get()[panelId]
      const resumes = !!stamp && stamp.agentId === current.agentId && stamp.binding === bindingOf(document.panel(panelId))
        && resumeCommandForAgent(stamp.agentId, stamp.sessionId, true) !== null
      return { agentId: current.agentId, agentName: AGENT_DEFS[current.agentId].displayName, ready: agentPhase(current) === 'attention', resumes }
    },
    move(panelId, { agentId, resumes }, { from, to }) {
      if (!resumes) return { kind: AGENT_LAUNCH.start, params: { agentId } }
      const terminalId = liveTerminal(panelId)
      if (terminalId) {
        const gone = presence.exited(terminalId).finally(() => { if (leaving.get(panelId) === gone) leaving.delete(panelId) })
        leaving.set(panelId, gone)
      }
      stampsFile.update((all) => {
        const stamp = all[panelId]
        // Its conversation is from where its last turn ran.
        return { ...all, [panelId]: { ...stamp, binding: bindingOf(document.panel(panelId)), moved: { from: stamp.moved?.from ?? from, to } } }
      })
      return TERMINAL_RESTORE_LAUNCH
    },
    onExit(listener) {
      exitListeners.add(listener)
      return () => { exitListeners.delete(listener) }
    },
    dispose() {
      disposed = true
      for (const timer of pendingAttention.values()) clearTimeout(timer)
      for (const terminalId of [...declared.keys()]) forgetDeclared(terminalId)
      pendingAttention.clear()
      for (const terminalId of [...workers.keys()]) dropWorkers(terminalId)
      for (const off of offs.splice(0)) off()
      stampsFile.dispose()
    },
  }
}
