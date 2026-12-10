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
//   3. Prepare workspace-scoped hook files (claude, codex, cursor, grok, kiro,
//      opencode) when a PTY starts, per `agentHookInjection`.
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
  agentHookInUse,
  agentHooksEnabled,
  normalizeAgentHookPayload,
  resolveAgentHookMode,
  type AgentApprovalDetection,
  type AgentHookAgentState,
  type AgentHookTrust,
  type AgentHookConfig,
  type AgentHookEvent,
  type AgentConversationMessage,
  type AgentId,
  type AgentSessionLocator,
  type AgentToolCall,
  type HookInjectionContext,
} from '../../contract'

const MAX_BODY_BYTES = 2 * 1024 * 1024
const CLI_CONFIG_ENV = ['PATH', 'HOME', 'USERPROFILE', 'CODEX_HOME']

export interface AgentHooks {
  cachedChanges(cwd: string): StoredChangesSnapshot | undefined
  onChanges(listener: (cwd: string) => void): () => void
  registerChangeTerminal(terminalId: string, terminal: AgentChangeTerminal): void
  unregisterChangeTerminal(terminalId: string): void
  listChanges(cwd: string): Promise<StoredAgentChange[]>
  listChangesForTotals(cwd: string): Promise<StoredAgentChange[]>
  readChanges(cwd: string, knownRevision?: string): Promise<StoredChangesSnapshot>
  /** Resolve context at the actual injection boundary, after lifecycle events.
   *  A static value is useful for callers without a delivery policy. */
  setPromptContext(terminalId: string, context: string | null | ((agentId: AgentId, sessionId?: string) => string | null)): void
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
   *  `config` carries per-agent tri-state overrides: 'auto' (default) injects
   *  only when the agent's own config folder exists in the cwd or optional
   *  base-workspace `baseCwd`, 'on' always injects, and 'off' strips any
   *  entries Cate previously wrote.
   *  Best-effort and idempotent; never touches the user's home dir (~/.codex,
   *  ~/.claude etc. are the CLIs' USER-GLOBAL config dirs — injection stays
   *  repo-local). */
  prepareWorkspace(cwd: string, config?: AgentHookConfig, baseCwd?: string, launchedAgentId?: AgentId): Promise<void>
  /** Inspect a workspace's per-agent hook-file injection state (for the
   *  Settings UI): which agents write repo files, whether each one's config
   *  folder is already in the repo (the 'auto' signal), and whether Cate has
   *  injected there. Read-only; runs on the host that owns the workspace.
   *  `approvals` also resolves config-based approval detection, which runs
   *  the CLI (Codex's app-server): only the Settings UI asks for it. */
  inspectWorkspace(cwd: string, options?: { approvals?: boolean }): Promise<AgentHookAgentState[]>
  /** Whether each agent's repo-local config folder is in a checkout (the
   *  'auto' in-use signal): all readiness needs. Filesystem only, unlike
   *  inspectWorkspace, whose approvals check can run an agent's CLI. */
  inspectFolders(cwd: string): Promise<Array<Pick<AgentHookAgentState, 'agentId' | 'folderPresent'>>>
  /** Whether Cate's hooks for one agent are installed for a checkout (its
   *  `injected` in inspectWorkspace), without inspecting the others. */
  hooksInstalled(cwd: string, agentId: AgentId): Promise<boolean>
  hookTrust(cwd: string, agentId: AgentId, terminalId: string): Promise<AgentHookTrust>
  /** Best-effort identity from one exact process's open transcript files.
   *  Supplies no lifecycle state and never scans for a recent session. */
  identifyProcessSession(agentId: AgentId, pid: number): Promise<AgentSessionLocator | null>
  /** Read the CLI's visible conversation from its own store on this host. */
  readConversation(session: AgentSessionLocator, conversationLog?: ConversationLog): Promise<AgentConversationMessage[] | null>
  /** Changes whenever the session's conversation may have (its store files'
   *  times and sizes); null when its store cannot tell. */
  conversationStamp(session: AgentSessionLocator): Promise<string | null>
  /** Report accepted PTY input on the same ordered stream as lifecycle hooks.
   *  Only terminals identified by a hook emit events; typed text is never sent. */
  noteInput(terminalId: string, data: string): void
  /** Release terminal-owned hook state (input correlation, pending title
   *  lookups) when a PTY exits or is killed. */
  forgetTerminal(terminalId: string): void
  /** The terminal's registered agent process exited (presence falling edge):
   *  its in-flight turn died with it, so no later input may end it. */
  noteAgentExited(terminalId: string): void
  /** Subscribe to normalized hook events. Returns an unsubscribe. */
  subscribe(onEvent: (event: AgentHookEvent) => void): () => void
  /** Subscribe to the completed tool calls hooks report, by terminal. */
  onToolCall(listener: (terminalId: string, call: AgentToolCall) => void): () => void
  /** The ingestion endpoint (boots it if needed) — for tests/diagnostics.
   *  `tokenFor` derives the bearer token a given terminal's posts must carry. */
  endpoint(): Promise<{ url: string; dir: string; tokenFor: (terminalId: string) => string }>
  /** Close the ingestion endpoint. The stable hooks dir is left in place —
   *  repo hook files embed its bridge paths, which must survive restarts. */
  dispose(): void
}

export interface AgentHooksDeps {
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
  /** Poll cadence (ms) of Claude's interrupt transcript tail-watch. Default
   *  600; tests lower it for speed. */
  interruptPollMs?: number
  /** Called on every AUTHENTICATED post for a known agent — including ones
   *  whose payload normalizes to null — with the poster's lineage claim
   *  (`pid`: the bridge's parent / the in-process agent itself; undefined
   *  when the poster didn't send one). AWAITED before the HTTP response goes
   *  out: the presence tracker's ancestry walk needs the bridge's process
   *  chain alive, and the bridge holds it exactly until it hears back. */
  onPost?: (post: { terminalId: string; agentId: AgentId; pid?: number }) => void | Promise<void>
  /** Tests may replace the filesystem-backed CLI session stores. */
  sessionStores?: AgentSessionStores
  /** Runtime-host home containing each CLI's session store. */
  homeDir?: string
  /** CLI-backed inspection requires the workspace to remain trusted. */
  isTrusted?: () => boolean
  /** Tests shorten the bounded post-hook metadata retry window. */
  titleRetryDelaysMs?: readonly number[]
  /** A reported edit could not be saved. */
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

/** True iff `dir` exists and is a directory — the 'auto' injection gate (an
 *  agent's repo-local config folder present means that agent is in use here). */
async function dirExists(dir: string): Promise<boolean> {
  try {
    return (await stat(dir)).isDirectory()
  } catch {
    return false
  }
}

/** agentHooksEnabled for one agent in a checkout, gathering its in-use
 *  signals: a launch as that agent, or its config folder in the checkout or
 *  the base workspace checkout. */
async function hooksEnabled(
  agentId: AgentId,
  config: AgentHookConfig | undefined,
  cwd: string | undefined,
  baseCwd: string | undefined,
  launchedAgentId: AgentId | undefined,
): Promise<boolean> {
  const mode = resolveAgentHookMode(config, agentId)
  if (mode !== 'auto') return agentHooksEnabled(mode, false)
  const folder = agentHookFolder(agentId)
  const folderPresent = launchedAgentId !== agentId && !!(folder && (
    (cwd && await dirExists(path.join(cwd, folder))) ||
    (baseCwd && await dirExists(path.join(baseCwd, folder)))
  ))
  return agentHooksEnabled(mode, agentHookInUse(agentId, { folderPresent, launchedAgentId }))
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

/** AgentHookSpec.hookRunnerEnv by agent id, baked into the bridge. */
const HOOK_RUNNER_ENV: Record<string, string> = Object.fromEntries(Object.entries(AGENT_HOOK_SPECS)
  .flatMap(([id, spec]) => spec.hookRunnerEnv ? [[id, spec.hookRunnerEnv]] : []))

const shQuote = (s: string): string => `'${s.replace(/'/g, `'\\''`)}'`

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
const HOOK_RUNNER_ENV = ${JSON.stringify(HOOK_RUNNER_ENV)}
let data = ''
process.stdin.setEncoding('utf8')
process.stdin.on('data', (c) => { data += c })
process.stdin.on('end', () => {
  const endpoint = process.env.${CATE_HOOK_ENDPOINT_ENV}
  const token = process.env.${CATE_HOOK_TOKEN_ENV}
  if (!endpoint || !token || !agentId) process.exit(0)
  // Cross-vendor guard (AgentHookSpec.hookRunnerEnv). A CLI may run OTHER
  // vendors' hook files (grok runs .claude/settings.local.json), firing the
  // wrapper we injected for them with its own payload. The runner's reserved
  // var deterministically names who ran us: drop the post unless the
  // wrapper's baked-in agent id agrees. The runner's own wrapper still
  // reports the event, so nothing is lost.
  const ranBy = Object.keys(HOOK_RUNNER_ENV).find((id) => process.env[HOOK_RUNNER_ENV[id]]) || null
  if (ranBy !== (HOOK_RUNNER_ENV[agentId] ? agentId : null)) process.exit(0)
  let payload
  try { payload = JSON.parse(data) } catch { payload = { raw: data } }
  // pid: the bridge's PARENT — the agent CLI (or its sh hook-command layer),
  // never the bridge itself. The daemon walks the ancestry from here to find
  // the agent process for liveness tracking.
  const body = JSON.stringify({ agentId, terminalId: process.env.${CATE_TERMINAL_ID_ENV} || null, pid: process.ppid, payload })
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
  req.on('timeout', () => { req.destroy(); process.exit(0) })
  req.on('error', () => process.exit(0))
  req.end(body)
})
// Hard cap so a wedged pipe can never hold the CLI's hook slot open.
setTimeout(() => process.exit(0), 10000)
`

export function createAgentHooks(deps: AgentHooksDeps): AgentHooks {
  const changes = createAgentChangesStore(deps.changesDir, deps.panelTitle, deps.patchHistory, deps.pullRequestNumber)
  const homeDir = deps.homeDir ?? os.homedir()
  const listeners = new Set<(event: AgentHookEvent) => void>()
  const toolCallListeners = new Set<(terminalId: string, call: AgentToolCall) => void>()
  let ready: Promise<HookState> | null = null
  let disposed = false
  const inputSessions = new Map<string, Pick<AgentHookEvent, 'agentId' | 'sessionId'>>()
  /** Terminals with a hook-proven turn in flight (and its id, when known). */
  const activeTurns = new Map<string, string | undefined>()
  const promptContexts = new Map<string, string | ((agentId: AgentId, sessionId?: string) => string | null)>()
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

  const takePromptContext = (agentId: AgentId, terminalId: string, sessionId?: string): string => {
    const source = promptContexts.get(terminalId)
    return (typeof source === 'function' ? source(agentId, sessionId) : source) ?? ''
  }
  const encodedPromptContext = (agentId: AgentId, terminalId: string, sessionId?: string): string => {
    const hook = AGENT_DEFS[agentId]?.promptContextHook
    if (hook !== 'additional-context' && hook !== 'additional-context-snake' && hook !== 'plain-text') return ''
    const context = takePromptContext(agentId, terminalId, sessionId)
    if (!context) return ''
    if (hook === 'additional-context-snake') return JSON.stringify({ additional_context: context })
    if (hook === 'additional-context') {
      return JSON.stringify({
        hookSpecificOutput: { hookEventName: 'UserPromptSubmit', additionalContext: context },
      })
    }
    return hook === 'plain-text' ? context : ''
  }

  let titleTracker: ReturnType<typeof createAgentTitleTracker> | null = null
  const emit = (event: AgentHookEvent): void => {
    if (event.kind === 'session-end') inputSessions.delete(event.terminalId)
    else if (event.kind !== 'session-title' && event.kind !== 'input-submit') {
      inputSessions.set(event.terminalId, { agentId: event.agentId, sessionId: event.sessionId })
    }
    if (event.kind === 'turn-start') activeTurns.set(event.terminalId, event.turnId)
    else if (event.kind === 'session-end') activeTurns.delete(event.terminalId)
    else if (event.kind === 'turn-end') {
      // A late turn-end for a turn a follow-up already replaced leaves it running.
      const active = activeTurns.get(event.terminalId)
      if (!active || !event.turnId || active === event.turnId) activeTurns.delete(event.terminalId)
    }
    for (const cb of listeners) {
      try { cb(event) } catch { /* a subscriber must not break ingestion */ }
    }
    titleTracker?.note(event)
  }
  const sessionStores = deps.sessionStores ?? AGENT_SESSION_STORES
  const conversationFiles = new Map<string, string[]>()
  titleTracker = createAgentTitleTracker({
    homeDir,
    stores: sessionStores,
    retryDelaysMs: deps.titleRetryDelaysMs,
    emit,
  })

  // -------------------------------------------------------------------------
  // Claude interrupt recovery — Claude exposes no user-interrupt hook. While
  // its turn is in flight we tail its transcript; the deterministic interrupt
  // marker synthesizes the turn-end that its hook API cannot report.
  // -------------------------------------------------------------------------
  interface InterruptWatch {
    agentId: AgentId
    sessionId: string | null
    cwd?: string
    transcriptPath: string
    marker: RegExp
    /** Transcript size at turn-start. Only bytes appended after it belong to
     *  the aborted turn, so a marker from an EARLIER turn in the same file is
     *  never re-detected. */
    baseline: number
  }
  const interruptWatches = new Map<string, InterruptWatch>()
  let interruptTimer: ReturnType<typeof setInterval> | null = null
  const INTERRUPT_TAIL_BYTES = 64 * 1024

  const fileSize = async (file: string): Promise<number> => {
    try { return (await stat(file)).size } catch { return 0 }
  }

  /** Read at most the last INTERRUPT_TAIL_BYTES of `file`, never before `from`.
   *  The marker is the last thing the CLI writes on abort, so a bounded tail
   *  read catches it however large the turn's output was. */
  const readTail = async (file: string, from: number): Promise<string> => {
    let fh: Awaited<ReturnType<typeof open>>
    try { fh = await open(file, 'r') } catch { return '' }
    try {
      const { size } = await fh.stat()
      const start = Math.max(from, size - INTERRUPT_TAIL_BYTES, 0)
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

  const stopInterruptTimerIfIdle = (): void => {
    if (interruptWatches.size === 0 && interruptTimer) {
      clearInterval(interruptTimer)
      interruptTimer = null
    }
  }

  const scanInterruptWatches = async (): Promise<void> => {
    for (const [terminalId, w] of [...interruptWatches]) {
      const tail = await readTail(w.transcriptPath, w.baseline)
      if (!tail) continue
      w.marker.lastIndex = 0
      if (!w.marker.test(tail)) continue
      // The CLI pushed no hook, so emit the turn-end its transcript now proves.
      // sessionId/cwd carry through from turn-start so the session-stamp
      // tracker re-stamps the same (correct) session; the raw marker lets a
      // consumer tell this apart from a real hook turn-end.
      interruptWatches.delete(terminalId)
      emit({
        terminalId,
        agentId: w.agentId,
        kind: 'turn-end',
        sessionId: w.sessionId,
        cwd: w.cwd,
        transcriptPath: w.transcriptPath,
        interrupted: true,
        raw: {},
      })
    }
    stopInterruptTimerIfIdle()
  }

  const ensureInterruptTimer = (): void => {
    if (interruptTimer || disposed) return
    interruptTimer = setInterval(() => { void scanInterruptWatches() }, deps.interruptPollMs ?? 600)
    interruptTimer.unref?.()
  }

  /** Arm/disarm the transcript watch off the normalized event stream. A
   *  turn-start for an agent whose interrupt is recovered from its transcript
   *  arms it (baselined at the
   *  current transcript size); a real turn-end/session-end disarms it (the
   *  turn ended through a hook — no recovery needed). turn-resume and
   *  permission-wait leave it armed: the turn is still in flight and still
   *  interruptible. */
  const updateInterruptWatch = async (event: AgentHookEvent): Promise<void> => {
    const rec = AGENT_HOOK_SPECS[event.agentId]?.interrupt
    if (rec?.via !== 'transcript') return
    switch (event.kind) {
      case 'turn-start':
        if (!event.transcriptPath) return
        interruptWatches.set(event.terminalId, {
          agentId: event.agentId,
          sessionId: event.sessionId,
          cwd: event.cwd,
          transcriptPath: event.transcriptPath,
          marker: rec.marker,
          baseline: await fileSize(event.transcriptPath),
        })
        ensureInterruptTimer()
        break
      case 'turn-end':
      case 'session-end':
        interruptWatches.delete(event.terminalId)
        stopInterruptTimerIfIdle()
        break
    }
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
            const context = takePromptContext(body.agentId as AgentId, body.terminalId, typeof body.sessionId === 'string' ? body.sessionId : undefined)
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
            let output = ''
            await deliver(terminalId, async () => {
              if (disposed) return
              // Presence lineage: every authenticated post from a known agent
              // counts, even one whose payload normalizes to null — the post
              // itself proves the agent is alive. Awaited BEFORE responding so
              // the bridge keeps its ancestry chain alive through the walk.
              if (deps.onPost && agentId in AGENT_HOOK_SPECS) {
                try {
                  await deps.onPost({
                    terminalId,
                    agentId: agentId as AgentId,
                    pid: typeof body.pid === 'number' ? body.pid : undefined,
                  })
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
                try { await changes.ingestHook(terminalId, agentId as AgentId, event, call) }
                catch (error) { deps.onChangeError?.(error) }
              }
              if (call) {
                for (const listener of toolCallListeners) {
                  try { listener(terminalId, call) } catch { /* a subscriber must not break ingestion */ }
                }
              }
              if (event) {
                emit(event)
                // Boundaries (including an identity first reported on submit)
                // are resolved before selecting and consuming the exact payload.
                if (event.kind === 'turn-start') output = encodedPromptContext(agentId as AgentId, terminalId, event.sessionId ?? undefined)
                // Awaited (a cheap local stat) so the watch is armed by the time
                // the bridge's post resolves — no window where the interrupt
                // marker could land before the baseline is taken.
                await updateInterruptWatch(event)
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
      const interrupt = data.includes('\x03')
      const report = (): void => {
        const session = inputSessions.get(terminalId)
        if (!session || disposed) return
        if (submit) emit({ terminalId, ...session, kind: 'input-submit', raw: {} })
        // An agent that reports neither a hook nor a transcript marker on
        // interrupt ends its hook-proven turn on this Ctrl-C edge instead.
        if (interrupt && activeTurns.has(terminalId)
          && AGENT_HOOK_SPECS[session.agentId]?.interrupt.via === 'input') {
          emit({ terminalId, ...session, kind: 'turn-end', turnId: activeTurns.get(terminalId), interrupted: true, raw: {} })
        }
      }
      // Config inspection can be asynchronous; input must not overtake the
      // permission event that prompted the user's response.
      if (deliveries.has(terminalId)) void deliver(terminalId, async () => report()).catch(() => {})
      else report()
    },
    forgetTerminal(terminalId) {
      titleTracker?.forget(terminalId)
      inputSessions.delete(terminalId)
      activeTurns.delete(terminalId)
      promptContexts.delete(terminalId)
      cliEnvs.delete(terminalId)
    },
    noteAgentExited(terminalId) {
      activeTurns.delete(terminalId)
    },
    setPromptContext(terminalId, context) {
      if (context) promptContexts.set(terminalId, context)
      else promptContexts.delete(terminalId)
    },
    registerChangeTerminal: (terminalId, terminal) => changes.registerTerminal(terminalId, terminal),
    unregisterChangeTerminal: (terminalId) => changes.unregisterTerminal(terminalId),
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
        const extra = AGENT_HOOK_SPECS[agent.id].ptyEnv?.(await hooksEnabled(agent.id, config, cwd, baseCwd, launchedAgentId))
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
      for (const agent of AGENTS) {
        const spec = AGENT_HOOK_SPECS[agent.id]
        if (!spec.projectFiles) continue
        const mode = resolveAgentHookMode(config, agent.id)
        // 'off': reclaim anything we previously injected, then move on.
        if (mode === 'off') {
          for (const pf of spec.projectFiles) {
            const filePath = path.join(cwd, pf.relPath)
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
        if (!await hooksEnabled(agent.id, config, cwd, autoBaseCwd, launchedAgentId)) continue
        const ctx = state.contexts.get(agent.id)!
        for (const pf of spec.projectFiles) {
          const filePath = path.join(cwd, pf.relPath)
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

    async readConversation(session, conversationLog) {
      const store = sessionStores[session.agentId]
      if (!store) return null
      try {
        return await store.conversation({ session, homeDir, conversationLog })
      } catch {
        return null
      }
    },

    async conversationStamp(session) {
      const store = sessionStores[session.agentId]
      if (!store?.files) return null
      // Locating can query a CLI's index: once found, a session's files stay.
      const key = `${session.agentId}\0${session.sessionId}\0${session.cwd ?? ''}`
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
          const folder = agentHookFolder(agent.id)
          folderPresent = folder ? await dirExists(path.join(cwd, folder)) : false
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
        const folder = agentHookFolder(agent.id)
        return { agentId: agent.id, folderPresent: repoLocal && !!folder && await dirExists(path.join(cwd, folder)) }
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

    onToolCall(listener) {
      toolCallListeners.add(listener)
      return () => { toolCallListeners.delete(listener) }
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
      activeTurns.clear()
      cliEnvs.clear()
      approvalCache.clear()
      hookTrustReads.clear()
      interruptWatches.clear()
      if (interruptTimer) {
        clearInterval(interruptTimer)
        interruptTimer = null
      }
      const pending = ready
      ready = null
      // The stable hooks dir is deliberately NOT removed: repo hook files
      // embed its bridge paths, which must stay valid across restarts.
      if (pending) {
        void pending.then((state) => { state.server.close() }).catch(() => {})
      }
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
