// Agent hooks: turns the per-agent declarations in the contract's hooks.ts
// into a live event stream.
//
//   1. Materialize a stable hooks dir (`<data>/agents/hooks/`) with Cate's
//      code for claude and codex. Its paths are in the env of terminals that
//      outlive a daemon, and running CLIs watch its files, so a file is only
//      written when its content changed.
//   2. Plant the hook env on every PTY: endpoint, per-terminal derived token
//      and CATE_TERMINAL_ID (the terminal <-> event correlation).
//   3. Prepare workspace-scoped hook files (opencode, pi) when a PTY starts,
//      point claude at its module in the hooks dir, and put codex's launcher
//      there first on PATH, per `agentHookInjection`.
//   4. Ingest hook posts on a loopback HTTP endpoint, normalize them and emit
//      AgentHookEvents to subscribers.
//   5. Hand Cate's prompts, interrupts and answers to the agents whose Cate
//      code waits for them there (links.ts).
//
// Transport: loopback HTTP with a per-terminal bearer token (HMAC-SHA256 of
// the pty id under a per-boot secret), so a process in one terminal cannot
// forge events for another. Hook handlers run on the runtime's own host (they
// are children of its PTYs), so loopback is enough. A unix socket was
// rejected because Cate's code in the CLIs posts with plain `fetch`.

import type { PatchHistory } from '@workspace/repository/runtime'
import { RpcError } from '@kernel/rpc/contract'
import { PATH_FIRST_ENV, pathKey, prependPath } from '@services/terminal/runtime'
import { writeFileAtomic } from '@kernel/state/node'
import { createHmac, randomBytes, timingSafeEqual } from 'crypto'
import http from 'http'
import os from 'os'
import path from 'path'
import { chmod, mkdir, readFile, stat, unlink, writeFile } from 'fs/promises'
import { createAgentChangesStore, type AgentChangeTerminal, type StoredAgentChange, type StoredChangesSnapshot } from '../changes/store'
import { AGENT_SESSION_STORES, createAgentTitleTracker } from '../sessions'
import type { AgentSessionStores } from '../sessions/types'
import type { ConversationLog } from '../sessions/conversationLog'
import { mainCheckoutOf } from './mainCheckout'
import { createAgentLinks, type AgentCommand } from './links'
import {
  AGENTS,
  AGENT_DEFS,
  AGENT_HOOK_SPECS,
  CATE_HOOK_MARKER,
  CATE_HOOK_ENDPOINT_ENV,
  CATE_HOOK_NODE_ENV,
  CATE_HOOK_TOKEN_ENV,
  CATE_TERMINAL_ID_ENV,
  agentHookFolder,
  agentHooksOn,
  agentInUse,
  isAgentId,
  runsAnywhere,
  normalizeAgentHookPayload,
  type AgentHookAgentState,
  type AgentHookConfig,
  type AgentHookEvent,
  type AgentHookSpec,
  type AgentFilePreview,
  type AgentSubagent,
  type AgentConversationMessage,
  type AgentId,
  type AgentSessionLocator,
  type AgentToolUse,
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
   *  injected there. Read-only; runs on the host that owns the workspace. */
  inspectWorkspace(cwd: string): Promise<AgentHookAgentState[]>
  /** Whether each agent's repo-local config folder is in a checkout, and its
   *  CLI on the computer: all readiness needs. */
  inspectFolders(cwd: string): Promise<AgentFolderState[]>
  /** Whether one agent finds Cate's hooks from a terminal: in its checkout, or
   *  wherever it runs when the terminal's environment brings them. */
  hooksInstalled(cwd: string, agentId: AgentId, terminalId: string): Promise<boolean>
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
  /** Reports what a terminal's agent did and no hook said, as one would. */
  report(terminalId: string, agentId: AgentId, did: Pick<AgentHookEvent, 'kind' | 'interrupted' | 'error'>): void
  /** Hands a command to the agent whose Cate code takes them
   *  (`takes`), with `askId` the answer to that; false when it did not
   *  come for it. */
  command(terminalId: string, command: AgentCommand, askId?: string): Promise<boolean>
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
  /** Closes the ingestion endpoint; the hooks dir stays. Resolves once nothing writes the recorded edits any more. */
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
  /** The node that runs codex's bridge. Default: this daemon's own. */
  nodePath?: string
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
}

interface HookState {
  dir: string
  url: string
  /** Per-boot secret the per-terminal bearer tokens derive from. */
  secret: string
  server: http.Server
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

/** The folders a `PATH`-like variable lists, without Cate's: another Cate's
 *  terminal may have set it. */
const withoutFolder = (listed: string | undefined, folder: string): string[] =>
  (listed ?? '').split(path.delimiter).filter((one) => one && path.basename(one) !== folder)

// A daemon launched from inside a Cate terminal inherits that terminal's
// agent-hook identity. It is never valid for the daemon's own children: a
// hooked PTY gets a fresh one from envForPty, and anything else (hook-less
// shells) must not report as it.
const INHERITED_HOOK_IDENTITY = new Set([CATE_HOOK_ENDPOINT_ENV, CATE_HOOK_TOKEN_ENV, CATE_HOOK_NODE_ENV, CATE_TERMINAL_ID_ENV])
/** The daemon's env for its children, minus what a parent Cate terminal planted. */
export function withoutInheritedHookIdentity(env: NodeJS.ProcessEnv): Record<string, string> {
  const own = Object.fromEntries(Object.entries(env).filter((entry): entry is [string, string] =>
    entry[1] !== undefined && !INHERITED_HOOK_IDENTITY.has(entry[0])))
  for (const { module, launcher } of Object.values(AGENT_HOOK_SPECS)) {
    for (const [key, code] of [[PATH_FIRST_ENV, launcher], [pathKey(own), launcher], [module?.env, module]] as const) {
      if (!key || !code || own[key] === undefined) continue
      const folders = withoutFolder(own[key], code.folder)
      if (folders.length) own[key] = folders.join(path.delimiter)
      else delete own[key]
    }
  }
  return own
}

export function createAgentHooks(deps: AgentHooksDeps): AgentHooks {
  const installed = (agentId: AgentId): boolean => deps.installed?.(agentId) ?? false
  const changes = createAgentChangesStore(deps.changesDir, deps.panelTitle, deps.patchHistory, deps.pullRequestNumber, deps.onChangeError)
  const homeDir = deps.homeDir ?? os.homedir()
  const listeners = new Set<(event: AgentHookEvent) => void>()
  const toolUseListeners = new Set<(terminalId: string, use: AgentToolUse) => void>()
  /** Sessions of agents that run inside a terminal's own, by terminal. */
  const nestedSessions = new Map<string, Set<string>>()
  /** The agents each terminal's environment brings Cate's code to. */
  const anywhere = new Map<string, Set<AgentId>>()
  let ready: Promise<HookState> | null = null
  let disposed = false
  const promptContexts = new Map<string, string | ((agentId: AgentId, sessionId?: string) => Promise<string | null>)>()
  /** Per-terminal delivery chain: whose post an event is takes a look at
   *  processes, and no later one may overtake it. */
  const deliveries = new Map<string, Promise<void>>()
  const links = createAgentLinks()
  const deliver = (terminalId: string, work: () => Promise<void>): Promise<void> => {
    const next = (deliveries.get(terminalId) ?? Promise.resolve()).catch(() => {}).then(work)
    deliveries.set(terminalId, next)
    void next.finally(() => {
      if (deliveries.get(terminalId) === next) deliveries.delete(terminalId)
    }).catch(() => {})
    return next
  }
  const takePromptContext = async (agentId: AgentId, terminalId: string, sessionId?: string): Promise<string> => {
    const source = promptContexts.get(terminalId)
    return (typeof source === 'function' ? await source(agentId, sessionId) : source) ?? ''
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
            askId?: unknown
            hello?: unknown
          }
          if (req.url === '/commands') {
            const { agentId, terminalId, pid } = body
            if (typeof terminalId !== 'string' || !isAgentId(agentId) || !AGENT_HOOK_SPECS[agentId].takes
              || !tokenMatches(req.headers.authorization, secret, terminalId)) {
              res.statusCode = 401; res.end(); return
            }
            // Its first word: an agent inside the terminal's own gets nothing.
            if (body.hello === true) {
              res.statusCode = await deps.onPost?.({ terminalId, agentId, pid: typeof pid === 'number' ? pid : undefined, starts: true }) === false ? 403 : 204
              res.end()
              return
            }
            const gone = new AbortController()
            res.on('close', () => { gone.abort() })
            const next = await links.next(terminalId, typeof body.askId === 'string' ? body.askId : undefined, gone.signal)
            res.statusCode = next === 'over' ? 409 : next ? 200 : 204
            if (next && next !== 'over') res.setHeader('content-type', 'application/json')
            res.end(next && next !== 'over' ? JSON.stringify(next) : undefined)
            return
          }
          if (req.url === '/prompt-context') {
            if (!isAgentId(body.agentId) || typeof body.terminalId !== 'string'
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
                reportUses(terminalId, spec.toolUses(body.payload as Record<string, unknown>))
              }
              if (event) {
                if (event.askId && event.kind !== 'permission-wait') links.settled(terminalId, event.askId)
                emit(event)
              }
            })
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

  /** One-time setup, lazy so a daemon that never spawns a terminal binds no
   *  port. A partially built dir left by a failed one is overwritten by the
   *  retry. */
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

    const secret = randomBytes(32).toString('hex')

    for (const { module, launcher } of Object.values(AGENT_HOOK_SPECS)) {
      for (const [relPath, content] of Object.entries({ ...module?.files, ...launcher?.files })) {
        // A running CLI loads a file anew when it is written.
        const file = path.join(dir, (module ?? launcher)!.folder, relPath)
        if (await readFile(file, 'utf-8').catch(() => null) !== content) await writeFileAtomic(file, content)
        if (launcher) await chmod(file, 0o755)
      }
    }

    const server = http.createServer((req, res) => handleRequest(req, res, secret))
    const port = await new Promise<number>((resolve, reject) => {
      server.once('error', reject)
      server.listen(0, '127.0.0.1', () => resolve((server.address() as { port: number }).port))
    })
    server.unref()
    return { dir, url: `http://127.0.0.1:${port}`, secret, server }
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
    command: (terminalId, command, askId) => links.give(terminalId, command, askId),
    forgetTerminal(terminalId) {
      links.forget(terminalId)
      anywhere.delete(terminalId)
      titleTracker?.forget(terminalId)
      promptContexts.delete(terminalId)
      nestedSessions.delete(terminalId)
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
        const { module, launcher } = AGENT_HOOK_SPECS[agent.id]
        if (!agentHooksOn(config, agent.id)) continue
        if (launcher) {
          const folder = path.join(state.dir, launcher.folder)
          Object.assign(out, prependPath(out, folder))
          // A shell's own startup files may put another folder before it.
          out[PATH_FIRST_ENV] = [folder, ...withoutFolder(out[PATH_FIRST_ENV], launcher.folder)].join(path.delimiter)
          out[CATE_HOOK_NODE_ENV] = deps.nodePath ?? process.execPath
          anywhere.set(ptyId, (anywhere.get(ptyId) ?? new Set()).add(agent.id))
        }
        if (!module) continue
        const folders = [...withoutFolder(out[module.env], module.folder), path.join(state.dir, module.folder)]
        anywhere.set(ptyId, (anywhere.get(ptyId) ?? new Set()).add(agent.id))
        out[module.env] = folders.join(path.delimiter)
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
        // What Cate writes no more it takes out of both.
        const targets = spec.projectFiles.flatMap((pf) =>
          (mainCheckout && !pf.build ? [cwd, mainCheckout] : [cwd]).map((dir) => ({ pf, filePath: path.join(dir, pf.relPath) })))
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
        for (const { pf, filePath } of targets) {
          let existing: string | null = null
          try {
            existing = await readFile(filePath, 'utf-8')
          } catch { /* absent */ }
          let wrote = false
          try {
            const next = pf.build ? pf.build(existing) : null
            const own = existing !== null && !pf.build ? pf.strip?.(existing) : null
            if (own && 'content' in own) await writeFile(filePath, own.content)
            if (next !== null) {
              await mkdir(path.dirname(filePath), { recursive: true })
              // An agent's own config file in the repo, in its format: not Cate state.
              await writeFile(filePath, next)
              wrote = true
            }
          } catch { /* best-effort — never block the terminal spawn */ }
          // Keep OUR file out of git status; a purely-user file we left alone
          // is not ours to hide.
          if (pf.build && (wrote || existing?.includes(CATE_HOOK_MARKER))) excludeRels.push(pf.relPath)
        }
      }
      if (excludeRels.length > 0) await ensureGitExcluded(cwd, excludeRels)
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

    async inspectWorkspace(cwd) {
      const repoLocal = isRepoLocalCwd(cwd, homeDir)
      const states: AgentHookAgentState[] = []
      for (const agent of AGENTS) {
        let folderPresent = false
        let injected = false
        // Only touch the filesystem for a real repo cwd (never ~ or a relative
        // path — same policy as prepareWorkspace).
        if (repoLocal) {
          folderPresent = await dirExists(path.join(cwd, agentHookFolder(agent.id)))
          const { module, launcher } = AGENT_HOOK_SPECS[agent.id]
          const code = module ?? launcher
          injected = code ? await dirExists(path.join(deps.hooksDir, code.folder)) : await injectedIn(agent.id, cwd)
        }
        states.push({ agentId: agent.id, displayName: agent.displayName, folderPresent, injected })
      }
      return states
    },

    async inspectFolders(cwd) {
      const repoLocal = isRepoLocalCwd(cwd, homeDir)
      return await Promise.all(AGENTS.map(async (agent) => {
        return { agentId: agent.id, installed: installed(agent.id), folderPresent: repoLocal && await dirExists(path.join(cwd, agentHookFolder(agent.id))) }
      }))
    },

    async hooksInstalled(cwd, agentId, terminalId) {
      if (runsAnywhere(agentId)) return anywhere.get(terminalId)?.has(agentId) === true
      return isRepoLocalCwd(cwd, homeDir) && await injectedIn(agentId, cwd)
    },

    report(terminalId, agentId, did) {
      const event: AgentHookEvent = { terminalId, agentId, sessionId: null, ...did, raw: {} }
      if (did.kind === 'turn-end') changes.ingestHook(terminalId, agentId, event, null)
      emit(event)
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
      const pending = ready
      ready = null
      // The hooks dir stays: terminals that outlive this daemon use it.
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
