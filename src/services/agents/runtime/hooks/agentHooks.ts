// Agent hooks: turns the per-agent declarations in the contract's hooks.ts
// into a live event stream.
//
//   1. Materialize a stable hooks dir (`<data>/agents/hooks/`): the
//      stdin -> HTTP bridge and per-agent bridge wrappers. Stable on purpose:
//      the bridge paths are embedded in repo-scoped hook files, where a
//      per-boot path would rewrite user repos every boot and re-trigger
//      codex's "modified since last trusted" review. Contents are rewritten
//      on every boot.
//   2. Plant the hook env on every PTY: endpoint, per-terminal derived token
//      and CATE_TERMINAL_ID (the terminal <-> event correlation).
//   3. Prepare workspace-scoped hook files (claude, codex, opencode, pi)
//      when a PTY starts, per `agentHookInjection`.
//   4. Ingest hook posts on a loopback HTTP endpoint, normalize them and emit
//      AgentHookEvents to subscribers.
//
// Transport: loopback HTTP with a per-terminal bearer token (HMAC-SHA256 of
// the pty id under a per-boot secret), so a process in one terminal cannot
// forge events for another. Hook handlers run on the runtime's own host (they
// are children of its PTYs), so loopback is enough. A unix socket was
// rejected because the in-process opencode plugin posts with plain `fetch`.
//
// Bridge: a tiny wrapper (sh on POSIX, .cmd on win32) running the runtime's
// own node binary on a runtime-written JS file. Node is not guaranteed on the
// user's PATH, but the runtime is always a working node on this host.

import type { PatchHistory } from '@workspace/repository/runtime'
import { RpcError } from '@kernel/rpc/contract'
import { shQuote } from '@runtime/daemon/contract'
import { createHmac, randomBytes, timingSafeEqual } from 'crypto'
import http from 'http'
import os from 'os'
import path from 'path'
import { chmod, mkdir, open, readFile, stat, unlink, writeFile } from 'fs/promises'
import { processFiles } from '../sessions/processFiles'
import { createAgentChangesStore, type AgentChangeTerminal, type StoredAgentChange, type StoredChangesSnapshot } from '../changes/store'
import { AGENT_SESSION_STORES, createAgentTitleTracker } from '../sessions'
import type { AgentSessionStores } from '../sessions/types'
import type { ConversationLog } from '../sessions/conversationLog'
import { APPROVAL_CONFIG_READERS, type ApprovalConfigReader } from './approvalConfig'
import { HOOK_TRUST_READERS, type HookTrustReader } from './hookTrust'
import { mainCheckoutOf } from './mainCheckout'
import {
  AGENTS,
  AGENT_APPROVAL_DETECTION,
  AGENT_DEFS,
  AGENT_HOOK_SPECS,
  CATE_HOOK_MARKER,
  CATE_HOOK_ENDPOINT_ENV,
  CATE_HOOK_TOKEN_ENV,
  CATE_TERMINAL_ID_ENV,
  agentHookFolder,
  agentHooksOn,
  agentInUse,
  normalizeAgentHookPayload,
  type AgentApprovalDetection,
  type AgentHookAgentState,
  type AgentHookTrust,
  type AgentHookConfig,
  type AgentHookEvent,
  type AgentHookSpec,
  type AgentFilePreview,
  type AgentSubagent,
  type AgentConversationMessage,
  type AgentId,
  type AgentSessionLocator,
  type AgentToolCall,
  type AgentToolUse,
  type HookInjectionContext,
  toolName,
} from '../../contract'

/** A tool result goes along whole, also an image it read. */
const MAX_BODY_BYTES = 64 * 1024 * 1024
const CLI_CONFIG_ENV = ['PATH', 'HOME', 'USERPROFILE', 'CODEX_HOME']

export interface AgentHooks {
  cachedChanges(cwd: string): StoredChangesSnapshot | undefined
  onChanges(listener: (cwd: string) => void): () => void
  registerChangeTerminal(terminalId: string, terminal: AgentChangeTerminal): void
  unregisterChangeTerminal(terminalId: string): void
  /** The agent in a terminal quit: what it had running writes nothing more. */
  changeAgentGone(terminalId: string): void
  listChanges(cwd: string): Promise<StoredAgentChange[]>
  listChangesForTotals(cwd: string): Promise<StoredAgentChange[]>
  readChanges(cwd: string, knownRevision?: string): Promise<StoredChangesSnapshot>
  /** Resolve context at the actual injection boundary, after lifecycle events.
   *  A static value is useful for callers without a delivery policy. */
  setPromptContext(terminalId: string, context: string | null | ((agentId: AgentId, sessionId?: string) => Promise<string | null>)): void
  /** The full spawn env for a PTY: hook endpoint + this terminal's derived
   *  token + CATE_TERMINAL_ID=ptyId. Agent-agnostic (the per-agent tri-state
   *  is enforced by prepareWorkspace, the only injection channel) and repo-free,
   *  so it is planted unconditionally: a hook file that was never written
   *  simply never reads it. Lazily boots the ingestion endpoint + hooks dir on
   *  first use; returns `env` unchanged when hook setup fails (a plain shell is
   *  always spawnable). */
  envForPty(
    ptyId: string,
    env: Record<string, string>,
    config?: AgentHookConfig,
    cwd?: string,
    baseCwd?: string,
    launchedAgentId?: AgentId,
  ): Promise<Record<string, string>>
  /** Write (or, for 'off', remove) workspace-scoped hook files for the PTY's
   *  cwd and keep the ones we wrote out of git status via .git/info/exclude.
   *  An agent that is on gets them where it is in use (`agentInUse`; its
   *  config folder may be in the optional base-workspace `baseCwd`), and
   *  'off' strips any entries Cate previously wrote.
   *  Best-effort and idempotent; never touches the user's home dir (~/.codex,
   *  ~/.claude etc. are the CLIs' USER-GLOBAL config dirs — injection stays
   *  repo-local). */
  prepareWorkspace(cwd: string, config?: AgentHookConfig, baseCwd?: string, launchedAgentId?: AgentId): Promise<void>
  /** Inspect a workspace's per-agent hook-file injection state (for the
   *  Settings UI): which agents write repo files, whether each one's config
   *  folder is already in the repo, and whether Cate has
   *  injected there. Read-only; runs on the host that owns the workspace.
   *  `approvals` also resolves config-based approval detection, which runs
   *  the CLI (Codex's app-server): only the Settings UI asks for it. */
  inspectWorkspace(cwd: string, options?: { approvals?: boolean }): Promise<AgentHookAgentState[]>
  /** Whether each agent's repo-local config folder is in a checkout, and its
   *  CLI on the computer: all readiness needs. Filesystem only, unlike
   *  inspectWorkspace, whose approvals check can run an agent's CLI. */
  inspectFolders(cwd: string): Promise<AgentFolderState[]>
  /** Whether Cate's hooks for one agent are installed for a checkout (its
   *  `injected` in inspectWorkspace), without inspecting the others. */
  hooksInstalled(cwd: string, agentId: AgentId): Promise<boolean>
  hookTrust(cwd: string, agentId: AgentId, terminalId: string): Promise<AgentHookTrust>
  /** Best-effort identity from one exact process's open transcript files.
   *  Supplies no lifecycle state and never scans for a recent session. */
  identifyProcessSession(agentId: AgentId, pid: number): Promise<AgentSessionLocator | null>
  /** Read the CLI's visible conversation from its own store on this host. */
  readConversation(session: AgentSessionLocator, conversationLog?: ConversationLog): Promise<AgentConversationMessage[] | null>
  /** Readies a session whose process is gone to continue in the checkout
   *  `to`. Rejects when its CLI could not. */
  relocateSession(agentId: AgentId, sessionId: string, to: string, env: NodeJS.ProcessEnv): Promise<void>
  /** The agents a session started. */
  readSubagents(session: AgentSessionLocator): Promise<AgentSubagent[]>
  /** Where a subagent's own session is. */
  subagentSession(session: AgentSessionLocator, id: string): Promise<AgentSessionLocator | null>
  /** An image a session's store holds. */
  readImage(session: AgentSessionLocator, id: string): Promise<AgentFilePreview | null>
  /** Changes whenever the session's conversation may have (its store files'
   *  times and sizes); null when its store cannot tell. */
  conversationStamp(session: AgentSessionLocator): Promise<string | null>
  /** Report accepted PTY input on the same ordered stream as lifecycle hooks.
   *  Only terminals identified by a hook emit events; typed text is never sent. */
  noteInput(terminalId: string, data: string): void
  /** Release terminal-owned hook state (input correlation, pending title
   *  lookups) when a PTY exits or is killed. */
  forgetTerminal(terminalId: string): void
  /** Subscribe to normalized hook events. Returns an unsubscribe. */
  subscribe(onEvent: (event: AgentHookEvent) => void): () => void
  /** Subscribe to what hooks report about tool calls, by terminal; ahead of
   *  the event of the same post. */
  onToolUse(listener: (terminalId: string, use: AgentToolUse) => void): () => void
  /** The ingestion endpoint (boots it if needed) — for tests/diagnostics.
   *  `tokenFor` derives the bearer token a given terminal's posts must carry. */
  endpoint(): Promise<{ url: string; dir: string; tokenFor: (terminalId: string) => string }>
  /** Close the ingestion endpoint. The stable hooks dir is left in place —
   *  repo hook files embed its bridge paths, which must survive restarts. */
  /** Resolves once nothing writes the recorded edits any more. */
  dispose(): Promise<void>
}

export type AgentFolderState = Pick<AgentHookAgentState, 'agentId' | 'folderPresent'> & { installed: boolean }

export interface AgentHooksDeps {
  /** Whether an agent's CLI is on the computer; without it, none is known to be. */
  installed?: (agentId: AgentId) => boolean
  pullRequestNumber?: (cwd: string) => number | undefined
  patchHistory?: PatchHistory
  /** `<data>/agents/changes`: the change history. */
  changesDir: string
  /** Captures a source panel's title with its recorded edits. */
  panelTitle?: (panelId: string) => string | undefined
  /** `<data>/agents/hooks`: the stable bridge dir. */
  hooksDir: string
  /** The node binary the bridge wrappers exec. Default: this daemon's own
   *  (process.execPath). Tests point it at a missing path to exercise the
   *  wrapper's fail-soft guard. */
  nodePath?: string
  /** Poll cadence (ms) of the transcript tail-watch (`unreportedEnd`). Default
   *  600; tests lower it for speed. */
  endPollMs?: number
  /** Called on every AUTHENTICATED post for a known agent — including ones
   *  whose payload normalizes to null — with the poster's lineage claim
   *  (`pid`: the bridge's parent / the in-process agent itself; undefined
   *  when the poster didn't send one). AWAITED before the HTTP response goes
   *  out: the presence tracker's ancestry walk needs the bridge's process
   *  chain alive, and the bridge holds it exactly until it hears back.
   *  Resolves false for a post of an agent that runs inside the terminal's
   *  own (a CLI it called in a command): it says nothing about that one. */
  onPost?: (post: { terminalId: string; agentId: AgentId; pid?: number; sessionId?: string; starts?: boolean }) => void | boolean | Promise<void | boolean>
  /** Tests may replace the filesystem-backed CLI session stores. */
  sessionStores?: AgentSessionStores
  /** Runtime-host home containing each CLI's session store. */
  homeDir?: string
  /** CLI-backed inspection requires the workspace to remain trusted. */
  isTrusted?: () => boolean
  /** Tests shorten the bounded post-hook metadata retry window. */
  titleRetryDelaysMs?: readonly number[]
  /** Agent edits could not be captured or saved. */
  onChangeError?: (error: unknown) => void
  /** Readers of each config-detected CLI's approval config (tests replace them). */
  approvalConfigReaders?: Partial<Record<AgentId, ApprovalConfigReader>>
  /** Readers of each CLI's hook trust (tests replace them). */
  hookTrustReaders?: Partial<Record<AgentId, HookTrustReader>>
}

interface HookState {
  dir: string
  url: string
  /** Per-boot secret the per-terminal bearer tokens derive from. */
  secret: string
  server: http.Server
  /** Per-agent injection context (the bridge wrapper path). */
  contexts: Map<AgentId, HookInjectionContext>
}

/** The bearer token a terminal's hook posts must carry: HMAC-SHA256 of the
 *  pty id under the per-boot secret. Binding the token to the terminal id
 *  means a process can only post events for ITS OWN terminal — reading the
 *  env of one PTY yields nothing that spoofs another. */
export function hookTokenForTerminal(secret: string, terminalId: string): string {
  return createHmac('sha256', secret).update(terminalId).digest('hex')
}

/** Whether `cwd` is a place we may plant repo-local hook files: an absolute
 *  path that is NOT the user's home dir (~/.claude, ~/.codex etc. are the
 *  CLIs' USER-GLOBAL config dirs — off-limits) and not empty/relative (which
 *  would resolve against the daemon's own cwd). */
export function isRepoLocalCwd(cwd: string, home: string): boolean {
  return !!cwd && path.isAbsolute(cwd) && !!home && path.resolve(cwd) !== path.resolve(home)
}

/** True iff `dir` exists and is a directory (an agent's repo-local config
 *  folder means that agent is in use here). */
async function dirExists(dir: string): Promise<boolean> {
  try {
    return (await stat(dir)).isDirectory()
  } catch {
    return false
  }
}

/** Whether one agent's hooks go into a checkout: it is on and in use there. */
async function hooksEnabled(
  agentId: AgentId,
  installed: boolean,
  config: AgentHookConfig | undefined,
  cwd: string | undefined,
  baseCwd: string | undefined,
  launchedAgentId: AgentId | undefined,
): Promise<boolean> {
  if (!agentHooksOn(config, agentId)) return false
  if (agentInUse({ launched: launchedAgentId === agentId, installed })) return true
  const folder = agentHookFolder(agentId)
  return !!(
    (cwd && await dirExists(path.join(cwd, folder))) ||
    (baseCwd && await dirExists(path.join(baseCwd, folder)))
  )
}

// A daemon launched from inside a Cate terminal inherits that terminal's
// agent-hook identity. It is never valid for the daemon's own children: a
// hooked PTY gets a fresh one from envForPty, and anything else (hook-less
// shells) must not report as it.
const INHERITED_HOOK_IDENTITY = new Set([CATE_HOOK_ENDPOINT_ENV, CATE_HOOK_TOKEN_ENV, CATE_TERMINAL_ID_ENV])
/** Every key=value a spec's ptyEnv plants, hooks on or off. Matched by value so
 *  a user's own setting of the same key (a real CODEX_EXEC_SERVER_URL) survives. */
const PLANTED_PTY_ENV = new Set(Object.values(AGENT_HOOK_SPECS).flatMap((spec) =>
  [true, false].flatMap((on) => Object.entries(spec.ptyEnv?.(on) ?? {}).map(([k, v]) => `${k}=${v}`))))

/** The daemon's env for its children, minus what a parent Cate terminal planted. */
export function withoutInheritedHookIdentity(env: NodeJS.ProcessEnv): Record<string, string> {
  return Object.fromEntries(Object.entries(env).filter((entry): entry is [string, string] =>
    entry[1] !== undefined && !INHERITED_HOOK_IDENTITY.has(entry[0]) && !PLANTED_PTY_ENV.has(`${entry[0]}=${entry[1]}`)))
}

/** Hook runners may pass command strings through Bash even on Windows. Use
 * forward slashes so Bash preserves the wrapper path without converting
 * cmd.exe's /d and /c switches into drive paths. */
export function bridgeHookCommand(wrapper: string, platform: NodeJS.Platform): string {
  return platform === 'win32' ? `"${wrapper.replaceAll('\\', '/')}"` : wrapper
}

/** The generic stdin→HTTP bridge all stdin-JSON CLIs share. The daemon's
 * response body is already encoded for the posting CLI, so forwarding it to
 * stdout uses the CLI's native submit-hook context channel. Always exits 0 —
 * a hook failure must never surface into the user's agent turn. */
const BRIDGE_JS = `// Generated by the Cate runtime daemon (agent hook injection). Do not edit.
'use strict'
const http = require('http')
const agentId = process.argv[2] || ''
let data = ''
process.stdin.setEncoding('utf8')
process.stdin.on('data', (c) => { data += c })
process.stdin.on('end', () => {
  const endpoint = process.env.${CATE_HOOK_ENDPOINT_ENV}
  const token = process.env.${CATE_HOOK_TOKEN_ENV}
  if (!endpoint || !token || !agentId) process.exit(0)
  let payload
  try { payload = JSON.parse(data) } catch { payload = { raw: data } }
  // pid: the bridge's PARENT — the agent CLI (or its sh hook-command layer),
  // never the bridge itself. The daemon walks the ancestry from here to find
  // the agent process for liveness tracking.
  const body = JSON.stringify({ agentId, terminalId: process.env.${CATE_TERMINAL_ID_ENV} || null, pid: process.ppid, payload })
  // Again when Cate was too busy to answer: a lost post would leave the
  // agent's state wrong. Nobody listening is not waited for.
  const post = (attempt) => {
    const req = http.request(endpoint + '/hook', {
      method: 'POST',
      headers: { 'content-type': 'application/json', authorization: 'Bearer ' + token, 'content-length': Buffer.byteLength(body) },
      timeout: 3000,
    }, (res) => {
      let output = ''
      res.setEncoding('utf8')
      res.on('data', (chunk) => { output += chunk })
      res.on('end', () => { if (res.statusCode === 200 && output) process.stdout.write(output); process.exit(0) })
    })
    req.on('timeout', () => req.destroy(new Error('timeout')))
    req.on('error', (error) => { if (error.code === 'ECONNREFUSED' || attempt === 3) process.exit(0); else post(attempt + 1) })
    req.end(body)
  }
  post(1)
})
// Hard cap so a wedged pipe can never hold the CLI's hook slot open.
setTimeout(() => process.exit(0), 10000)
`

export function createAgentHooks(deps: AgentHooksDeps): AgentHooks {
  const installed = (agentId: AgentId): boolean => deps.installed?.(agentId) ?? false
  const changes = createAgentChangesStore(deps.changesDir, deps.panelTitle, deps.patchHistory, deps.pullRequestNumber, deps.onChangeError)
  const homeDir = deps.homeDir ?? os.homedir()
  const listeners = new Set<(event: AgentHookEvent) => void>()
  const toolUseListeners = new Set<(terminalId: string, use: AgentToolUse) => void>()
  /** Sessions of agents that run inside a terminal's own, by terminal. */
  const nestedSessions = new Map<string, Set<string>>()
  let ready: Promise<HookState> | null = null
  let disposed = false
  const inputSessions = new Map<string, Pick<AgentHookEvent, 'agentId' | 'sessionId'>>()
  const promptContexts = new Map<string, string | ((agentId: AgentId, sessionId?: string) => Promise<string | null>)>()
  /** The env each PTY's CLI resolves its config with. */
  const cliEnvs = new Map<string, NodeJS.ProcessEnv>()
  const approvalCache = new Map<string, { time: number; value: Promise<AgentApprovalDetection> }>()
  const hookTrustReads = new Map<string, Promise<AgentHookTrust>>()
  const hookTrustReader = (agentId: AgentId): HookTrustReader | undefined => (deps.hookTrustReaders ?? HOOK_TRUST_READERS)[agentId]
  const inspectHookTrust = (agentId: AgentId, cwd: string, env?: NodeJS.ProcessEnv): Promise<AgentHookTrust> => {
    const reader = hookTrustReader(agentId)
    if (!reader || disposed || deps.isTrusted?.() === false) return Promise.resolve('unknown')
    const key = JSON.stringify([agentId, cwd, ...CLI_CONFIG_ENV.map((name) => env?.[name] ?? process.env[name])])
    const pending = hookTrustReads.get(key)
    if (pending) return pending
    const read = reader(cwd, env)
      .catch((): AgentHookTrust => 'unknown')
      .finally(() => { hookTrustReads.delete(key) })
    hookTrustReads.set(key, read)
    return read
  }
  /** Per-terminal delivery chain: an approval config read is asynchronous,
   *  and neither later hooks nor PTY input may overtake the event awaiting it. */
  const deliveries = new Map<string, Promise<void>>()
  const deliver = (terminalId: string, work: () => Promise<void>): Promise<void> => {
    const next = (deliveries.get(terminalId) ?? Promise.resolve()).catch(() => {}).then(work)
    deliveries.set(terminalId, next)
    void next.finally(() => {
      if (deliveries.get(terminalId) === next) deliveries.delete(terminalId)
    }).catch(() => {})
    return next
  }
  /** Cached for 30 s per cwd and config-relevant env; Settings refreshes. */
  const approvalConfig = (agentId: AgentId, cwd: string, env?: NodeJS.ProcessEnv, refresh = false): Promise<AgentApprovalDetection> => {
    const reader = (deps.approvalConfigReaders ?? APPROVAL_CONFIG_READERS)[agentId]
    if (!reader) return Promise.resolve(AGENT_APPROVAL_DETECTION[agentId])
    const key = JSON.stringify([agentId, cwd, ...reader.envKeys.map((k) => env?.[k] ?? process.env[k])])
    const cached = approvalCache.get(key)
    if (!refresh && cached && Date.now() - cached.time < 30_000) return cached.value
    const value = reader.read(cwd, { env })
      .catch(() => AGENT_APPROVAL_DETECTION[agentId])
    approvalCache.set(key, { time: Date.now(), value })
    return value
  }

  const takePromptContext = async (agentId: AgentId, terminalId: string, sessionId?: string): Promise<string> => {
    const source = promptContexts.get(terminalId)
    return (typeof source === 'function' ? await source(agentId, sessionId) : source) ?? ''
  }
  const encodedPromptContext = async (agentId: AgentId, terminalId: string, sessionId?: string): Promise<string> => {
    if (AGENT_DEFS[agentId]?.promptContextHook !== 'additional-context') return ''
    const context = await takePromptContext(agentId, terminalId, sessionId)
    if (!context) return ''
    return JSON.stringify({
      hookSpecificOutput: { hookEventName: 'UserPromptSubmit', additionalContext: context },
    })
  }

  const reportUses = (terminalId: string, uses: readonly AgentToolUse[]): void => {
    for (const use of uses) {
      for (const listener of toolUseListeners) {
        try { listener(terminalId, use) } catch { /* a subscriber must not break ingestion */ }
      }
    }
  }

  let titleTracker: ReturnType<typeof createAgentTitleTracker> | null = null
  const emit = (event: AgentHookEvent): void => {
    if (event.kind === 'session-end') inputSessions.delete(event.terminalId)
    else if (event.kind !== 'session-title' && event.kind !== 'input-submit' && event.kind !== 'input-cancel') {
      inputSessions.set(event.terminalId, { agentId: event.agentId, sessionId: event.sessionId })
    }
    for (const cb of listeners) {
      try { cb(event) } catch { /* a subscriber must not break ingestion */ }
    }
    titleTracker?.note(event)
  }
  const sessionStores = deps.sessionStores ?? AGENT_SESSION_STORES
  /** By session, then call: what running tool calls have done so far. */
  const toolProgress = new Map<string, Map<string, unknown>>()
  const storeContext = (session: AgentSessionLocator) => ({ session, homeDir, toolProgress: toolProgress.get(session.sessionId) })
  const conversationFiles = new Map<string, string[]>()
  titleTracker = createAgentTitleTracker({
    homeDir,
    stores: sessionStores,
    retryDelaysMs: deps.titleRetryDelaysMs,
    emit,
  })

  // -------------------------------------------------------------------------
  // Turn ends with no hook: while a turn (or a compaction) is in flight we tail
  // the transcript of a CLI that may say so there only (`unreportedEnd`) and
  // synthesize the turn-end its hook API cannot report.
  // -------------------------------------------------------------------------
  interface EndWatch {
    agentId: AgentId
    sessionId: string | null
    turnId?: string
    cwd?: string
    transcriptPath: string
    read: NonNullable<AgentHookSpec['unreportedEnd']>
    /** Transcript size at the start. Only bytes appended after it belong to
     *  this turn, so an earlier turn's end is never re-detected. */
    baseline: number
    /** When it started (epoch ms). */
    since: number
  }
  const endWatches = new Map<string, EndWatch>()
  let endTimer: ReturnType<typeof setInterval> | null = null
  const END_TAIL_BYTES = 64 * 1024
  const CALLS_READ_BYTES = 8 * 1024 * 1024

  const fileSize = async (file: string): Promise<number> => {
    try { return (await stat(file)).size } catch { return 0 }
  }

  /** Read at most the last END_TAIL_BYTES of `file`, never before `from`.
   *  The end is among the last things a CLI writes, so a bounded tail read
   *  catches it however large the turn's output was. */
  const readTail = async (file: string, from: number): Promise<string> => {
    let fh: Awaited<ReturnType<typeof open>>
    try { fh = await open(file, 'r') } catch { return '' }
    try {
      const { size } = await fh.stat()
      const start = Math.max(from, size - END_TAIL_BYTES, 0)
      const len = size - start
      if (len <= 0) return ''
      const buf = Buffer.allocUnsafe(len)
      await fh.read(buf, 0, len, start)
      return buf.toString('utf8')
    } catch {
      return ''
    } finally {
      try { await fh.close() } catch { /* already gone */ }
    }
  }

  const stopEndTimerIfIdle = (): void => {
    if (endWatches.size === 0 && endTimer) {
      clearInterval(endTimer)
      endTimer = null
    }
  }

  const scanEndWatches = async (): Promise<void> => {
    for (const [terminalId, w] of [...endWatches]) {
      const tail = await readTail(w.transcriptPath, w.baseline)
      const end = tail ? w.read(tail, w.turnId, w.since) : null
      if (!end || endWatches.get(terminalId) !== w) continue
      endWatches.delete(terminalId)
      const ended: AgentHookEvent = {
        terminalId,
        agentId: w.agentId,
        kind: 'turn-end',
        sessionId: w.sessionId,
        turnId: w.turnId,
        cwd: w.cwd,
        transcriptPath: w.transcriptPath,
        ...end,
        raw: {},
      }
      // The turn's spans end with it.
      changes.ingestHook(terminalId, w.agentId, ended, null)
      emit(ended)
    }
    stopEndTimerIfIdle()
  }

  const ensureEndTimer = (): void => {
    if (endTimer || disposed) return
    endTimer = setInterval(() => { void scanEndWatches() }, deps.endPollMs ?? 600)
    endTimer.unref?.()
  }

  /** Arm/disarm the transcript watch off the normalized event stream. A
   *  turn-start or compaction of a CLI with `unreportedEnd` arms it (baselined at
   *  the current transcript size); a turn-end, session-end or finished
   *  compaction disarms it (that was reported through a hook). */
  const updateEndWatch = async (event: AgentHookEvent, since: number): Promise<void> => {
    const read = AGENT_HOOK_SPECS[event.agentId]?.unreportedEnd
    if (!read) return
    if (event.kind === 'turn-end' || event.kind === 'session-end' || event.compacting === false) {
      endWatches.delete(event.terminalId)
      stopEndTimerIfIdle()
    } else if ((event.kind === 'turn-start' || event.compacting) && event.transcriptPath) {
      endWatches.set(event.terminalId, {
        agentId: event.agentId,
        sessionId: event.sessionId,
        turnId: event.turnId,
        cwd: event.cwd,
        transcriptPath: event.transcriptPath,
        read,
        baseline: await fileSize(event.transcriptPath),
        since,
      })
      ensureEndTimer()
    }
  }

  /** Commands whose end the CLI's transcript records (`endedCalls`), from
   *  their start: read on from `offset` until each ended. */
  interface CallWatch {
    agentId: AgentId
    sessionId: string | null
    calls: Map<string, { name: string; subagentId?: string; returned?: true }>
    offset: number
    /** The line being written at the last read. */
    rest: Buffer
  }
  const callWatches = new Map<string, Map<string, CallWatch>>()
  let callTimer: ReturnType<typeof setTimeout> | null = null

  const readOn = async (file: string, watch: CallWatch): Promise<string> => {
    let fh: Awaited<ReturnType<typeof open>>
    try { fh = await open(file, 'r') } catch { return '' }
    try {
      const { size } = await fh.stat()
      const buf = Buffer.allocUnsafe(Math.min(Math.max(0, size - watch.offset), CALLS_READ_BYTES))
      const { bytesRead } = await fh.read(buf, 0, buf.length, watch.offset)
      watch.offset += bytesRead
      const all = Buffer.concat([watch.rest, buf.subarray(0, bytesRead)])
      const end = all.lastIndexOf(10) + 1
      watch.rest = all.subarray(end)
      return all.subarray(0, end).toString('utf8')
    } catch {
      return ''
    } finally {
      try { await fh.close() } catch { /* already gone */ }
    }
  }

  const scanCallWatches = async (): Promise<void> => {
    callTimer = null
    for (const [terminalId, files] of [...callWatches]) {
      for (const [file, watch] of [...files]) {
        // In the terminal's order: an end must not overtake its start.
        await deliver(terminalId, async () => {
          const appended = await readOn(file, watch)
          if (disposed || callWatches.get(terminalId)?.get(file) !== watch) return
          for (const use of AGENT_HOOK_SPECS[watch.agentId].endedCalls!(appended)) {
            const call = use.callId ? watch.calls.get(use.callId) : undefined
            if (!call) continue
            watch.calls.delete(use.callId!)
            reportUses(terminalId, [{ ...use, ...(call.subagentId ? { subagentId: call.subagentId } : {}) }])
            if (!call.subagentId) {
              emit({ terminalId, agentId: watch.agentId, kind: 'activity', sessionId: watch.sessionId, tool: { id: use.callId!, name: call.name, done: true }, raw: {} })
            }
          }
          if (watch.calls.size === 0) files.delete(file)
        }).catch(() => {})
      }
      if (files.size === 0 && callWatches.get(terminalId) === files) callWatches.delete(terminalId)
    }
    ensureCallTimer()
  }

  const ensureCallTimer = (): void => {
    if (callTimer || disposed || callWatches.size === 0) return
    callTimer = setTimeout(() => { void scanCallWatches() }, deps.endPollMs ?? 600)
    callTimer.unref?.()
  }

  const watchCalls = async (terminalId: string, agentId: AgentId, payload: Record<string, unknown>, uses: readonly AgentToolUse[]): Promise<void> => {
    if (!AGENT_HOOK_SPECS[agentId].endedCalls) return
    const file = typeof payload.transcript_path === 'string' ? payload.transcript_path : null
    if (!file) return
    for (const use of uses) {
      if (!use.callId || !use.name || toolName(use.name) !== 'Bash') continue
      const files = callWatches.get(terminalId) ?? new Map<string, CallWatch>()
      let watch = files.get(file)
      if (use.phase === 'start') {
        if (!watch) {
          watch = { agentId, sessionId: typeof payload.session_id === 'string' ? payload.session_id : null, calls: new Map(), offset: await fileSize(file), rest: Buffer.alloc(0) }
          files.set(file, watch)
          callWatches.set(terminalId, files)
        }
        // One that returned and has no record by now gets none.
        for (const [id, call] of watch.calls) if (call.returned) watch.calls.delete(id)
        watch.calls.set(use.callId, { name: use.name, ...(use.subagentId ? { subagentId: use.subagentId } : {}) })
      } else {
        const call = watch?.calls.get(use.callId)
        if (call) call.returned = true
      }
    }
    ensureCallTimer()
  }

  /** Constant-time check of the presented bearer against the terminal's
   *  derived token. Length equality is checked first (timingSafeEqual throws
   *  on mismatched lengths; the expected length is public anyway). */
  const tokenMatches = (authorization: string | undefined, secret: string, terminalId: string): boolean => {
    if (!authorization?.startsWith('Bearer ')) return false
    const presented = Buffer.from(authorization.slice('Bearer '.length))
    const expected = Buffer.from(hookTokenForTerminal(secret, terminalId))
    return presented.length === expected.length && timingSafeEqual(presented, expected)
  }

  const handleRequest = (req: http.IncomingMessage, res: http.ServerResponse, secret: string): void => {
    if (req.method !== 'POST') { res.statusCode = 405; res.end(); return }
    let size = 0
    const chunks: Buffer[] = []
    req.on('data', (c: Buffer) => {
      size += c.length
      if (size > MAX_BODY_BYTES) { req.destroy(); return }
      chunks.push(c)
    })
    req.on('error', () => { /* client vanished mid-post */ })
    req.on('end', () => {
      void (async () => {
        try {
          const body = JSON.parse(Buffer.concat(chunks).toString('utf8')) as {
            agentId?: unknown
            terminalId?: unknown
            pid?: unknown
            payload?: unknown
            sessionId?: unknown
          }
          if (req.url === '/prompt-context') {
            const hook = AGENTS.find((agent) => agent.id === body.agentId)?.promptContextHook
            if (hook !== 'endpoint' || typeof body.terminalId !== 'string'
              || !tokenMatches(req.headers.authorization, secret, body.terminalId)) {
              res.statusCode = 401; res.end(); return
            }
            // Not the terminal's own agent: the context is not for it.
            const nested = typeof body.sessionId === 'string' && nestedSessions.get(body.terminalId)?.has(body.sessionId)
            const context = nested ? '' : await takePromptContext(body.agentId as AgentId, body.terminalId, typeof body.sessionId === 'string' ? body.sessionId : undefined)
            res.statusCode = 200
            res.setHeader('content-type', 'text/plain; charset=utf-8')
            res.end(context)
            return
          }
          if (
            typeof body.agentId === 'string' &&
            typeof body.terminalId === 'string' &&
            body.terminalId &&
            typeof body.payload === 'object' &&
            body.payload !== null
          ) {
            // The token is PER TERMINAL (HMAC of the claimed terminalId), so it
            // can only be validated after the body names the terminal. A forged
            // terminalId fails here: its token lives only in that pty's env.
            if (!tokenMatches(req.headers.authorization, secret, body.terminalId)) {
              res.statusCode = 401
              res.end()
              return
            }
            const event = normalizeAgentHookPayload(body.agentId, body.terminalId, body.payload as Record<string, unknown>)
            const agentId = body.agentId
            const terminalId = body.terminalId
            const since = Date.now()
            let output = ''
            await deliver(terminalId, async () => {
              if (disposed) return
              let nested = false
              // Presence lineage: every authenticated post from a known agent
              // counts, even one whose payload normalizes to null — the post
              // itself proves the agent is alive. Awaited BEFORE responding so
              // the bridge keeps its ancestry chain alive through the walk.
              if (deps.onPost && agentId in AGENT_HOOK_SPECS) {
                try {
                  nested = await deps.onPost({
                    terminalId,
                    agentId: agentId as AgentId,
                    pid: typeof body.pid === 'number' ? body.pid : undefined,
                    sessionId: event?.sessionId ?? undefined,
                    starts: event?.kind === 'session-start',
                  }) === false
                } catch { /* presence tracking must never fail the hook */ }
              }
              // An ambiguous permission-check of a CLI whose approvals are
              // told apart by config carries that config's mode.
              if (event?.kind === 'permission-check' && AGENT_APPROVAL_DETECTION[event.agentId].source === 'config') {
                event.approvalMode = event.cwd && path.isAbsolute(event.cwd)
                  ? (await approvalConfig(event.agentId, event.cwd, cliEnvs.get(terminalId))).mode : 'unknown'
              }
              if (disposed) return
              const spec = AGENT_HOOK_SPECS[agentId as AgentId]
              const call = spec ? spec.toolCall(body.payload as Record<string, unknown>) : null
              if (spec) {
                try { changes.ingestHook(terminalId, agentId as AgentId, event, call, spec.toolStart?.(body.payload as Record<string, unknown>) ?? null) }
                catch (error) { deps.onChangeError?.(error) }
              }
              // Its edits count; the rest is about an agent of its own.
              if (nested) {
                if (event?.sessionId) nestedSessions.set(terminalId, (nestedSessions.get(terminalId) ?? new Set()).add(event.sessionId))
                return
              }
              if (event?.sessionId) nestedSessions.get(terminalId)?.delete(event.sessionId)
              const progress = spec?.toolProgress?.(body.payload as Record<string, unknown>)
              if (progress) {
                const calls = toolProgress.get(progress.sessionId) ?? new Map<string, unknown>()
                toolProgress.set(progress.sessionId, calls.set(progress.callId, progress.details))
              }
              // By then the store has what the last turn's calls did.
              if (event?.sessionId && (event.kind === 'turn-start' || event.kind === 'session-end')) toolProgress.delete(event.sessionId)
              if (spec) {
                const uses = spec.toolUses(body.payload as Record<string, unknown>)
                await watchCalls(terminalId, agentId as AgentId, body.payload as Record<string, unknown>, uses)
                reportUses(terminalId, uses)
              }
              if (event) {
                emit(event)
                // Boundaries (including an identity first reported on submit)
                // are resolved before selecting and consuming the exact payload.
                // A turn the CLI started itself carries nobody's prompt.
                if (event.kind === 'turn-start' && !event.automatic) output = await encodedPromptContext(agentId as AgentId, terminalId, event.sessionId ?? undefined)
                // Awaited (a cheap local stat) so the watch is armed by the time
                // the bridge's post resolves — no window where the interrupt
                // marker could land before the baseline is taken.
                await updateEndWatch(event, since)
              }
            })
            if (output) {
              res.statusCode = 200
              res.setHeader('content-type', 'text/plain; charset=utf-8')
              res.end(output)
              return
            }
          }
          res.statusCode = 204
          res.end()
        } catch {
          res.statusCode = 400
          res.end()
        }
      })()
    })
  }

  /** One-time (lazy) setup: hooks dir + bridge + wrappers + endpoint.
   *  Lazy so a daemon that never spawns a terminal binds no port. The dir is
   *  a STABLE per-user location (not a per-boot mkdtemp): its bridge paths
   *  are embedded in repo-scoped hook files, and codex keys its persisted
   *  hook trust on them — a churning path would rewrite user repos and
   *  re-prompt "modified since last trusted" on every restart. Contents are
   *  still (re)written on every boot; a partially-built dir left by a failed
   *  setup is harmless and overwritten by the retry. */
  const ensureReady = (): Promise<HookState> => {
    if (ready) return ready
    ready = buildState(deps.hooksDir)
    // A failed setup must not wedge every later PTY create on the same
    // rejection — reset so the next create retries.
    ready.catch(() => { ready = null })
    return ready
  }

  /** Populate the stable hooks dir and bind the ingestion endpoint. */
  const buildState = async (dir: string): Promise<HookState> => {
    await mkdir(dir, { recursive: true })

    const bridgeJs = path.join(dir, 'cate-hook-bridge.js')
    await writeFile(bridgeJs, BRIDGE_JS)

    const secret = randomBytes(32).toString('hex')
    const contexts = new Map<AgentId, HookInjectionContext>()
    const nodePath = deps.nodePath ?? process.execPath

    for (const agent of AGENTS) {
      // Per-agent bridge wrapper: hook configs get ONE command path with no
      // args (codex runs the command string directly), so the agent id rides
      // as a baked-in argv of the wrapper. sh script on POSIX, .cmd on win32.
      // NOTE: the wrapper CONTENT embeds this daemon's node (process.execPath)
      // and is rewritten every boot — two daemons sharing this dir (dev build
      // + packaged app) flip-flop it between their node paths. Benign: both
      // are working node binaries, and codex's hook trust keys on the wrapper
      // PATH (via hooks.json), which never changes.
      //
      // The exec is GUARDED on the binary still being there. That path lives
      // in a provisioned runtime install, and an install can be replaced under
      // a running daemon; without the guard, sh reports "cannot execute: No
      // such file or directory" straight into the user's agent transcript. A
      // hook that cannot run must degrade to a silent no-op, like BRIDGE_JS's
      // always-exit-0 contract.
      const wrapper = path.join(dir, `cate-hook-bridge-${agent.id}${process.platform === 'win32' ? '.cmd' : ''}`)
      if (process.platform === 'win32') {
        await writeFile(wrapper, `@echo off\r\nif not exist "${nodePath}" exit /b 0\r\n"${nodePath}" "${bridgeJs}" "${agent.id}" %*\r\n`)
      } else {
        const q = shQuote(nodePath)
        await writeFile(wrapper, `#!/bin/sh\n[ -x ${q} ] || exit 0\nexec ${q} ${shQuote(bridgeJs)} ${shQuote(agent.id)} "$@"\n`)
        await chmod(wrapper, 0o755)
      }

      contexts.set(agent.id, { bridgeCommand: bridgeHookCommand(wrapper, process.platform) })
    }

    const server = http.createServer((req, res) => handleRequest(req, res, secret))
    const port = await new Promise<number>((resolve, reject) => {
      server.once('error', reject)
      server.listen(0, '127.0.0.1', () => resolve((server.address() as { port: number }).port))
    })
    server.unref()
    return { dir, url: `http://127.0.0.1:${port}`, secret, server, contexts }
  }

  /** A repo hook file carrying Cate's marker. */
  const injectedIn = async (agentId: AgentId, cwd: string): Promise<boolean> => {
    const spec = AGENT_HOOK_SPECS[agentId]
    for (const pf of spec.projectFiles ?? []) {
      try {
        if ((await readFile(path.join(cwd, pf.relPath), 'utf-8')).includes(CATE_HOOK_MARKER)) return true
      } catch { /* absent — not injected via this path */ }
    }
    return false
  }

  return {
    noteInput(terminalId, data) {
      if (disposed) return
      // The PTY write and hook ingestion run on this host. A busy client
      // therefore receives permission-wait before its corresponding input,
      // even when both events are still queued for delivery.
      const submit = data.includes('\r')
      // Esc and Ctrl-C alone, as a terminal or the kitty keyboard protocol
      // sends them.
      const cancel = data === '\x1b' || data === '\x03' || data === '\x1b[27u' || data === '\x1b[99;5u'
      const report = (): void => {
        const session = inputSessions.get(terminalId)
        if (!session || disposed) return
        if (submit || cancel) emit({ terminalId, ...session, kind: submit ? 'input-submit' : 'input-cancel', raw: {} })
      }
      // Config inspection can be asynchronous; input must not overtake the
      // permission event that prompted the user's response.
      if (deliveries.has(terminalId)) void deliver(terminalId, async () => report()).catch(() => {})
      else report()
    },
    forgetTerminal(terminalId) {
      titleTracker?.forget(terminalId)
      inputSessions.delete(terminalId)
      promptContexts.delete(terminalId)
      cliEnvs.delete(terminalId)
      nestedSessions.delete(terminalId)
      callWatches.delete(terminalId)
    },
    setPromptContext(terminalId, context) {
      if (context) promptContexts.set(terminalId, context)
      else promptContexts.delete(terminalId)
    },
    registerChangeTerminal: (terminalId, terminal) => changes.registerTerminal(terminalId, terminal),
    unregisterChangeTerminal: (terminalId) => changes.unregisterTerminal(terminalId),
    changeAgentGone: (terminalId) => changes.agentGone(terminalId),
    listChanges: (cwd) => changes.list(cwd),
    listChangesForTotals: (cwd) => changes.listForTotals(cwd),
    onChanges: (listener) => changes.onChange(listener),
    cachedChanges: (cwd) => changes.cached(cwd),
    readChanges: (cwd, knownRevision) => changes.readChanges(cwd, knownRevision),
    async envForPty(ptyId, env, config, cwd, baseCwd, launchedAgentId) {
      if (disposed) return env
      cliEnvs.set(ptyId, Object.fromEntries(
        CLI_CONFIG_ENV.filter((key) => env[key] !== undefined).map((key) => [key, env[key]]),
      ))
      let state: HookState
      try {
        state = await ensureReady()
      } catch {
        return env // hook setup failed — spawn a plain shell
      }
      const out = { ...env }
      out[CATE_HOOK_ENDPOINT_ENV] = state.url
      out[CATE_HOOK_TOKEN_ENV] = hookTokenForTerminal(state.secret, ptyId)
      out[CATE_TERMINAL_ID_ENV] = ptyId
      for (const agent of AGENTS) {
        const extra = AGENT_HOOK_SPECS[agent.id].ptyEnv?.(await hooksEnabled(agent.id, installed(agent.id), config, cwd, baseCwd, launchedAgentId))
        for (const [key, value] of Object.entries(extra ?? {})) out[key] ??= value
      }
      return out
    },

    async prepareWorkspace(cwd, config, baseCwd, launchedAgentId) {
      if (disposed) return
      // Never plant (or strip) agent files in the user's home dir or against a
      // non-absolute cwd — see isRepoLocalCwd.
      if (!isRepoLocalCwd(cwd, homeDir)) return
      const autoBaseCwd = baseCwd && isRepoLocalCwd(baseCwd, homeDir)
        ? baseCwd
        : undefined
      let state: HookState
      try {
        state = await ensureReady()
      } catch {
        return
      }
      const excludeRels: string[] = []
      // The workspace root when `cwd` is a linked worktree of it. Another main
      // checkout is outside the workspace, so not Cate's to write to.
      const mainCheckout = autoBaseCwd && await mainCheckoutOf(cwd) === autoBaseCwd ? autoBaseCwd : null
      for (const agent of AGENTS) {
        const spec = AGENT_HOOK_SPECS[agent.id]
        if (!spec.projectFiles) continue
        const targets = (mainCheckout && spec.readsMainCheckout ? [cwd, mainCheckout] : [cwd])
          .flatMap((dir) => spec.projectFiles!.map((pf) => ({ pf, filePath: path.join(dir, pf.relPath) })))
        // 'off': reclaim anything we previously injected, then move on.
        if (!agentHooksOn(config, agent.id)) {
          for (const { pf, filePath } of targets) {
            let existing: string
            try {
              existing = await readFile(filePath, 'utf-8')
            } catch { continue /* absent — nothing to strip */ }
            try {
              const res = pf.strip?.(existing)
              if (res && 'delete' in res) await unlink(filePath)
              // An agent's own config file in the repo, in its format: not Cate state.
              else if (res && 'content' in res && res.content !== existing) await writeFile(filePath, res.content)
            } catch { /* best-effort — never block the terminal spawn */ }
          }
          continue
        }
        if (!await hooksEnabled(agent.id, installed(agent.id), config, cwd, autoBaseCwd, launchedAgentId)) continue
        const ctx = state.contexts.get(agent.id)!
        for (const { pf, filePath } of targets) {
          let existing: string | null = null
          try {
            existing = await readFile(filePath, 'utf-8')
          } catch { /* absent */ }
          let wrote = false
          try {
            const next = pf.build(existing, ctx)
            if (next !== null) {
              await mkdir(path.dirname(filePath), { recursive: true })
              // An agent's own config file in the repo, in its format: not Cate state.
              await writeFile(filePath, next)
              wrote = true
            }
          } catch { /* best-effort — never block the terminal spawn */ }
          // Keep OUR file out of git status; a purely-user file we left alone
          // is not ours to hide.
          if (wrote || existing?.includes(CATE_HOOK_MARKER)) excludeRels.push(pf.relPath)
        }
      }
      if (excludeRels.length > 0) await ensureGitExcluded(cwd, excludeRels)
    },

    async identifyProcessSession(agentId, pid) {
      const identify = sessionStores[agentId]?.processSession
      return identify ? identify(await processFiles(pid), homeDir).catch(() => null) : null
    },

    async relocateSession(agentId, sessionId, to, env) {
      const relocate = sessionStores[agentId].relocate
      if (!relocate) return
      // It runs the CLI, and trust may be gone since the terminal asked.
      if (deps.isTrusted?.() === false) throw new RpcError('untrusted', 'The workspace is not trusted')
      await relocate(sessionId, to, env)
    },

    async readConversation(session, conversationLog) {
      const store = sessionStores[session.agentId]
      if (!store) return null
      try {
        return await store.conversation({ ...storeContext(session), conversationLog })
      } catch {
        return null
      }
    },

    async readSubagents(session) {
      return await sessionStores[session.agentId]?.subagents(storeContext(session)).catch(() => []) ?? []
    },

    async subagentSession(session, id) {
      return await sessionStores[session.agentId]?.subagentSession(storeContext(session), id).catch(() => null) ?? null
    },

    async readImage(session, id) {
      return await sessionStores[session.agentId]?.image(storeContext(session), id).catch(() => null) ?? null
    },

    async conversationStamp(session) {
      const store = sessionStores[session.agentId]
      if (!store?.files) return null
      // Locating can query a CLI's index: once found, a session's files stay.
      const key = `${session.agentId}\0${session.sessionId}\0${session.cwd ?? ''}\0${session.subagentId ?? ''}`
      let files = conversationFiles.get(key)
      if (!files) {
        files = await store.files({ session, homeDir }).catch(() => [])
        if (files.length === 0) return null
        conversationFiles.set(key, files)
      }
      const stamps = await Promise.all(files.map((file) => stat(file).then((info) => `${info.mtimeMs}:${info.size}`, () => '-')))
      return session.leafId === undefined ? stamps.join('|') : `${session.leafId ?? 'root'}|${stamps.join('|')}`
    },

    async inspectWorkspace(cwd, options = {}) {
      if (options.approvals) approvalCache.clear()
      const repoLocal = isRepoLocalCwd(cwd, homeDir)
      const states: AgentHookAgentState[] = []
      for (const agent of AGENTS) {
        let folderPresent = false
        let injected = false
        // Only touch the filesystem for a real repo cwd (never ~ or a relative
        // path — same policy as prepareWorkspace).
        if (repoLocal) {
          folderPresent = await dirExists(path.join(cwd, agentHookFolder(agent.id)))
          injected = await injectedIn(agent.id, cwd)
        }
        const approval = AGENT_APPROVAL_DETECTION[agent.id]
        states.push({
          agentId: agent.id, displayName: agent.displayName, folderPresent, injected,
          ...(hookTrustReader(agent.id) && injected && options.approvals ? { hookTrust: await inspectHookTrust(agent.id, cwd) } : {}),
          approvalDetection: approval.source === 'config' && repoLocal && options.approvals ? await approvalConfig(agent.id, cwd, undefined, true) : approval,
        })
      }
      return states
    },

    async inspectFolders(cwd) {
      const repoLocal = isRepoLocalCwd(cwd, homeDir)
      return await Promise.all(AGENTS.map(async (agent) => {
        return { agentId: agent.id, installed: installed(agent.id), folderPresent: repoLocal && await dirExists(path.join(cwd, agentHookFolder(agent.id))) }
      }))
    },

    async hooksInstalled(cwd, agentId) {
      return isRepoLocalCwd(cwd, homeDir) && await injectedIn(agentId, cwd)
    },

    async hookTrust(cwd, agentId, terminalId) {
      const env = cliEnvs.get(terminalId)
      return env && isRepoLocalCwd(cwd, homeDir) ? inspectHookTrust(agentId, cwd, env) : 'unknown'
    },

    subscribe(onEvent) {
      listeners.add(onEvent)
      return () => { listeners.delete(onEvent) }
    },

    onToolUse(listener) {
      toolUseListeners.add(listener)
      return () => { toolUseListeners.delete(listener) }
    },

    async endpoint() {
      const state = await ensureReady()
      return {
        url: state.url,
        dir: state.dir,
        tokenFor: (terminalId: string) => hookTokenForTerminal(state.secret, terminalId),
      }
    },

    dispose() {
      disposed = true
      titleTracker?.dispose()
      titleTracker = null
      listeners.clear()
      inputSessions.clear()
      cliEnvs.clear()
      approvalCache.clear()
      hookTrustReads.clear()
      endWatches.clear()
      callWatches.clear()
      if (callTimer) clearTimeout(callTimer)
      if (endTimer) {
        clearInterval(endTimer)
        endTimer = null
      }
      const pending = ready
      ready = null
      // The stable hooks dir is deliberately NOT removed: repo hook files
      // embed its bridge paths, which must stay valid across restarts.
      if (pending) {
        void pending.then((state) => { state.server.close() }).catch(() => {})
      }
      return changes.dispose()
    },
  }
}

/**
 * Add `/<rel>` anchors for the hook files to the repo's .git/info/exclude
 * (NEVER .gitignore — user repos stay byte-identical). Handles worktrees: a
 * `.git` FILE points at .git/worktrees/<name>, whose `commondir` locates the
 * shared git dir where info/exclude lives. Best-effort throughout — on any
 * failure the hook files merely show up as untracked.
 */
export async function ensureGitExcluded(cwd: string, relPaths: string[]): Promise<void> {
  try {
    // Find the enclosing repo root (the dir holding `.git`).
    let repoRoot: string | null = null
    let dotGit: string | null = null
    for (let dir = cwd; ; dir = path.dirname(dir)) {
      const candidate = path.join(dir, '.git')
      try {
        await stat(candidate)
        repoRoot = dir
        dotGit = candidate
        break
      } catch { /* keep walking up */ }
      if (dir === path.dirname(dir)) return // hit fs root — not a repo
    }
    // Resolve the git dir: a directory, or a worktree's `gitdir:` pointer file
    // (then its commondir for the shared info/ dir).
    let gitDir = dotGit!
    if ((await stat(dotGit!)).isFile()) {
      const m = (await readFile(dotGit!, 'utf-8')).match(/^gitdir:\s*(.+)\s*$/m)
      if (!m) return
      gitDir = path.resolve(repoRoot!, m[1].trim())
    }
    try {
      const common = (await readFile(path.join(gitDir, 'commondir'), 'utf-8')).trim()
      gitDir = path.resolve(gitDir, common)
    } catch { /* no commondir — gitDir IS the common dir */ }

    const excludePath = path.join(gitDir, 'info', 'exclude')
    let existing = ''
    try {
      existing = await readFile(excludePath, 'utf-8')
    } catch { /* absent — created below */ }
    const lines = relPaths
      .map((rel) => '/' + path.relative(repoRoot!, path.join(cwd, rel)).split(path.sep).join('/'))
      .filter((line) => !line.startsWith('/..')) // cwd outside the repo — never write a bogus anchor
      .filter((line) => !existing.split('\n').includes(line))
    if (lines.length === 0) return
    await mkdir(path.dirname(excludePath), { recursive: true })
    const sep = existing.length === 0 || existing.endsWith('\n') ? '' : '\n'
    await writeFile(excludePath, existing + sep + lines.join('\n') + '\n')
  } catch { /* best-effort */ }
}
