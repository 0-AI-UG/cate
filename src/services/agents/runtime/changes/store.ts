import { createHash, randomUUID } from 'node:crypto'
import { lstat, readFile, readdir, stat, unlink } from 'node:fs/promises'
import { realpathSync } from 'node:fs'
import path from 'node:path'
import type { PatchHistory } from '@workspace/repository/runtime'
import { parseReviewPatch } from '@workspace/repository/contract'
import { createRevisionWriter, type RevisionWriter } from '@kernel/state/contract'
import { writeJsonAtomic, writeJsonExclusive } from '@kernel/state/node'
import {
  AGENT_HOOK_SPECS,
  type AgentChangeRecord,
  type AgentChangedFile,
  type AgentHookEvent,
  type AgentId,
  type AgentToolCall,
} from '../../contract'
import { filesFromPatch } from './edits'

/** Where hook posts come from: a terminal's PTY, bound to the checkout it
 *  runs in. */
export interface AgentChangeTerminal { cwd: string; panelId?: string }

/** A record as stored: the terminal PTY it came from and that terminal's
 *  panel. The agents service resolves it to the contract's record. */
export type StoredAgentChange = Omit<AgentChangeRecord, 'panelIds' | 'files'> & {
  files: Array<AgentChangeRecord['files'][number] & { baseCommit?: string }>
  terminalId: string
  panelId?: string
}

export interface StoredChangesSnapshot {
  revision: string
  records?: StoredAgentChange[]
}

export type AgentChangesStore = ReturnType<typeof createAgentChangesStore>

/** A window in which one agent may write: one tool call, or a whole turn for
 *  a CLI that announces no tool start. */
interface Span {
  key: string
  session: string
  terminalId: string
  panelId?: string
  title?: string
  agentId: AgentId
  sessionId: string
  turnId: string
  tool?: string
  start: number
  end?: number
}

/** Spans are timed in whole milliseconds (rounded down), ctimes finer. Linux
 *  and Windows stamp files with the time of their last clock tick, so a ctime
 *  can be this much older than the write (ms, for the slowest usual tick). */
const CTIME_LAG = { linux: 10, win32: 16 }[process.platform as string] ?? 0
/** On Windows, Node reads its wall clock from the last tick and counts on from
 *  there, so it can run up to one tick behind the time files are stamped with
 *  (ms): a write late in a span can look made after it. */
const CTIME_LEAD = process.platform === 'win32' ? 16 : 0

/**
 * Change history per checkout in `<data>/agents/changes/<sha256(cwd)>.d/`.
 * When a span ends or a call completes, the checkout is snapshotted (`PatchHistory.snapshot`, its
 * Git state kept in the folder's `git/`), and every changed file goes to the
 * spans whose time contains its ctime, so shell commands count like edit
 * tools. A file written while several agents' spans were open goes to each
 * agent, marked `ambiguous`; of one agent's overlapping spans (a subagent's
 * call inside the call that started it) the latest has it. Records hold patches only, never prompts or tool
 * output; each publishes a unique file. Only this store updates its commit
 * attribution or removes verified reverts; patches are never duplicated as hunks.
 */
export function createAgentChangesStore(directory: string, panelTitle?: (panelId: string) => string | undefined, history?: PatchHistory, pullRequestNumber?: (cwd: string) => number | undefined, onError?: (error: unknown) => void) {
  const canonical = (cwd: string) => { try { return realpathSync.native(cwd) } catch { return path.resolve(cwd) } }
  const listeners = new Set<(cwd: string) => void>()
  const notify = (cwd: string) => {
    for (const listener of listeners) { try { listener(cwd) } catch { /* Subscribers cannot interrupt capture or reads. */ } }
  }
  const terminals = new Map<string, AgentChangeTerminal>()
  const turns = new Map<string, string>()
  const spans = new Map<string, Span[]>()
  const captures = new Map<string, RevisionWriter>()
  const snapshotAt = new Map<string, number>()
  // Wall time, as file ctimes are, but strictly increasing, so spans and
  // snapshots are ordered as they happened even within one millisecond.
  let last = 0
  const now = () => (last = Math.max(Date.now(), last + 0.001))
  let disposed = false
  const queues = new Map<string, Set<Promise<void>>>()
  const hash = (value: string) => createHash('sha256').update(value).digest('hex')
  const folderFor = (cwd: string) => path.join(directory, hash(canonical(cwd)) + '.d')
  type DiskRecord = Omit<StoredAgentChange, 'files'> & { files: Array<Omit<StoredAgentChange['files'][number], 'hunks'> & { hunks?: StoredAgentChange['files'][number]['hunks'] }> }
  type Entry = { record?: DiskRecord; decoded?: StoredAgentChange }
  const encode = (record: StoredAgentChange): Entry => ({ record: { ...record, files: record.files.map((file) => {
    const { hunks, ...rest } = file
    return file.patch && JSON.stringify(parseReviewPatch(file.patch)) === JSON.stringify(hunks) ? rest : file
  }) } })
  const decode = (record: DiskRecord): StoredAgentChange => ({ ...record, files: record.files.map((file) => ({ ...file, hunks: file.hunks ?? parseReviewPatch(file.patch ?? '') })) })
  const listings = new Map<string, { stamp: string; names: string[] }>()
  const loaded = new Map<string, { revision: string; records: StoredAgentChange[] }>()
  const snapshots = new Map<string, StoredChangesSnapshot>()
  const versions = new Map<string, number>()
  const reading = new Map<string, { version: number; task: Promise<StoredChangesSnapshot> }>()
  const entries = new Map<string, Entry>()

  const snapshotOf = (records: StoredAgentChange[]): StoredChangesSnapshot => ({
    revision: hash(JSON.stringify(records.map((record) => [record.id, record.files.map((file) => [file.path, file.commit?.hash, file.uncommitted])]))),
    records,
  })

  const save = async (record: StoredAgentChange): Promise<void> => {
    const cwd = record.cwd
    const pending = writeJsonExclusive(path.join(folderFor(cwd), `${record.id}.json`), encode(record))
    const active = queues.get(cwd) ?? new Set<Promise<void>>()
    active.add(pending)
    queues.set(cwd, active)
    try {
      await pending
      listings.delete(cwd)
      loaded.delete(cwd)
      versions.set(cwd, (versions.get(cwd) ?? 0) + 1)
    } finally {
      active.delete(pending)
      if (!active.size) queues.delete(cwd)
    }
  }
  const readChanges = async (cwd: string): Promise<StoredChangesSnapshot> => {
    cwd = canonical(cwd)
    await captures.get(cwd)?.flush()
    await Promise.all(queues.get(cwd) ?? [])
    const folder = folderFor(cwd)
    const stamp = await stat(folder).then((s) => `${s.mtimeMs}:${s.ctimeMs}`, (error: NodeJS.ErrnoException) => {
      if (error.code === 'ENOENT') return ''; throw error
    })
    const previous = listings.get(cwd)
    const names = previous?.stamp === stamp ? previous.names : (await readdir(folder).catch((error: NodeJS.ErrnoException) => {
      if (error.code === 'ENOENT') return [] as string[]; throw error
    })).filter((name) => name.endsWith('.json')).sort()
    listings.set(cwd, { stamp, names })
    const directoryRevision = hash(JSON.stringify(names))
    const cached = loaded.get(cwd)
    const records = new Map<string, StoredAgentChange>()
    if (cached?.revision === directoryRevision) for (const record of cached.records) records.set(record.id, record)
    else for (let start = 0; start < names.length; start += 32) {
      const batch = await Promise.all(names.slice(start, start + 32).map(async (name) => {
        const file = path.join(folder, name)
        const cached = entries.get(file)
        if (cached) return cached
        const raw = await readFile(file, 'utf8').catch((error: NodeJS.ErrnoException) => {
          if (error.code === 'ENOENT') return null
          throw error
        })
        if (raw === null) return null
        const entry = JSON.parse(raw) as Entry
        entries.set(file, entry)
        return entry
      }))
      for (const entry of batch) {
        if (entry?.record && !records.has(entry.record.id)) records.set(entry.record.id, entry.decoded ??= decode(entry.record))
      }
    }
    const all = [...records.values()].sort((a, b) => a.createdAt.localeCompare(b.createdAt) || a.id.localeCompare(b.id))
    loaded.set(cwd, { revision: directoryRevision, records: all })
    // Recorded edits are already useful before Git attribution finishes. On a
    // cold read, publish them once and verify their live classification next.
    if (!snapshots.has(cwd)) {
      snapshots.set(cwd, snapshotOf(all))
      notify(cwd)
    }
    const evidence = await history?.reconcile(cwd, all.flatMap((record) => record.files.map((file) => ({ ...file, key: `${record.id}:${file.path}`, createdAt: record.createdAt }))))
    const retained: StoredAgentChange[] = []
    for (const record of all) {
      const files = record.files.filter((file) => !evidence?.get(`${record.id}:${file.path}`)?.reverted).map((file) => {
        const state = evidence?.get(`${record.id}:${file.path}`)
        return state ? { ...file, commit: state.commit ?? file.commit, uncommitted: state.uncommitted } : file
      })
      // Commit identity is durable, so a restart does not rediscover every
      // historical patch. Working-tree status stays computed, never persisted.
      if (files.length !== record.files.length || files.some((file, index) => file.commit?.hash !== record.files[index]?.commit?.hash)) {
        const target = path.join(folder, `${record.id}.json`)
        if (files.length) await writeJsonAtomic(target, encode({ ...record, files: files.map(({ uncommitted: _live, ...file }) => file) }))
        else await unlink(target).catch((error: NodeJS.ErrnoException) => { if (error.code !== 'ENOENT') throw error })
        entries.delete(target)
        listings.delete(cwd)
        loaded.delete(cwd)
      }
      if (files.length) retained.push({ ...record, files })
    }

    const snapshot = snapshotOf(retained)
    snapshots.set(cwd, snapshot)
    return snapshot
  }
  const readShared = async (cwd: string, knownRevision?: string, throughVersion?: number): Promise<StoredChangesSnapshot> => {
    cwd = canonical(cwd)
    let current = reading.get(cwd)
    if (!current) {
      current = { version: versions.get(cwd) ?? 0, task: readChanges(cwd) }
      reading.set(cwd, current)
    }
    const { task, version } = current
    try {
      const snapshot = await task
      // Review waits for the latest edits. The badge only needs this refresh's
      // edits and will get another notification for anything saved during it.
      // Only edits saved by now count, or busy agents would keep it waiting.
      const wanted = throughVersion ?? versions.get(cwd) ?? 0
      if (version < wanted) {
        if (reading.get(cwd) === current) reading.delete(cwd)
        return readShared(cwd, knownRevision, wanted)
      }
      return knownRevision === snapshot.revision ? { revision: snapshot.revision } : snapshot
    } finally { if (reading.get(cwd) === current) reading.delete(cwd) }
  }

  const list = async (cwd: string) => (await readShared(cwd)).records!
  const captureOnce = async (cwd: string): Promise<void> => {
    if (!history) return
    const startedAt = now()
    const since = snapshotAt.get(cwd)
    const patch = await history.snapshot(cwd, path.join(folderFor(cwd), 'git'))
    // The snapshot holds what was written while it ran, too.
    const finishedAt = now()
    snapshotAt.set(cwd, startedAt)
    const open = spans.get(cwd) ?? []
    const owned = new Map<Span, AgentChangedFile[]>()
    for (const file of filesFromPatch(cwd, patch)) {
      const changedAt = await lstat(path.join(cwd, file.path)).then((s) => s.ctimeMs, () => undefined)
      const isOld = since !== undefined && changedAt !== undefined && changedAt + CTIME_LAG < since
      // A deleted file, one written again since, or one whose folder was
      // moved (its own ctime is older) is known only to have changed between
      // the two snapshots.
      const [from, to] = changedAt !== undefined && changedAt - CTIME_LEAD <= finishedAt && !isOld ? [Math.floor(changedAt) - CTIME_LEAD, changedAt + CTIME_LAG] : [since ?? startedAt, finishedAt]
      // Spans are in the order they started, so the latest of a terminal's agent stays.
      const owners = [...new Map(open.filter((span) => span.start <= to && (span.end ?? Infinity) >= from).map((span) => [span.terminalId, span])).values()]
      for (const span of owners) owned.set(span, [...owned.get(span) ?? [], owners.length > 1 ? { ...file, ambiguous: true } : file])
    }
    spans.set(cwd, open.filter((span) => span.end === undefined || span.end >= startedAt))
    for (const [span, files] of owned) {
      const baseCommit = await history.capture(cwd, files)
      const prNumber = pullRequestNumber?.(cwd)
      await save({ id: hash(JSON.stringify([span.key, span.start, startedAt])), agentId: span.agentId, sessionId: span.sessionId, turnId: span.turnId,
        ...(span.tool ? { tool: span.tool } : {}),
        terminalId: span.terminalId, panelId: span.panelId,
        ...(span.panelId && span.title ? { panelTitles: { [span.panelId]: span.title } } : {}),
        ...(prNumber ? { prNumber } : {}),
        cwd,
        // The earliest it can have been written, so a commit the call made
        // itself is never older than the edit.
        createdAt: new Date(Math.max(span.start, since ?? 0)).toISOString(), files: files.map((file) => ({ ...file, ...(baseCommit ? { baseCommit } : {}) })) })
    }
    if (owned.size) notify(cwd)
  }
  /** One capture at a time per checkout; a request during one runs another after it. */
  const capture = (cwd: string): void => {
    if (disposed) return
    let writer = captures.get(cwd)
    if (!writer) {
      writer = createRevisionWriter(() => captureOnce(cwd).catch((error) => onError?.(error)))
      captures.set(cwd, writer)
    }
    writer.markDirty()
    void writer.flush()
  }
  /** What ran in a terminal is gone and writes nothing more: its open spans end. */
  const endSpans = (terminalId: string, cwd: string) => {
    const open = spans.get(cwd)?.filter((span) => span.terminalId === terminalId && span.end === undefined) ?? []
    for (const span of open) span.end = now()
    if (open.length) capture(cwd)
  }

  return {
    cached(cwd: string) { return snapshots.get(canonical(cwd)) },
    onChange(listener: (cwd: string) => void) { listeners.add(listener); return () => { listeners.delete(listener) } },
    registerTerminal(terminalId: string, terminal: AgentChangeTerminal) {
      const cwd = canonical(terminal.cwd)
      terminals.set(terminalId, { ...terminal, cwd })
      // The first snapshot is the baseline the terminal's writes are told from.
      capture(cwd)
    },
    unregisterTerminal(terminalId: string) {
      const terminal = terminals.get(terminalId)
      terminals.delete(terminalId)
      if (terminal) endSpans(terminalId, terminal.cwd)
    },
    /** The agent in a terminal quit; not every CLI's hooks say so. */
    agentGone(terminalId: string) {
      const terminal = terminals.get(terminalId)
      if (terminal) endSpans(terminalId, terminal.cwd)
    },
    list,
    async listForTotals(cwd: string) {
      cwd = canonical(cwd)
      return (await readShared(cwd, undefined, versions.get(cwd) ?? 0)).records!
    },
    readChanges: (cwd: string, knownRevision?: string) => readShared(cwd, knownRevision),
    ingestHook(terminalId: string, agentId: AgentId, event: AgentHookEvent | null, call: AgentToolCall | null, started: AgentToolCall | null = null) {
      const terminal = terminals.get(terminalId)
      if (!terminal) return
      const sessionId = event?.sessionId ?? call?.sessionId ?? started?.sessionId
      if (!sessionId) return
      const session = JSON.stringify([agentId, sessionId])
      const explicitTurn = event?.turnId ?? call?.turnId ?? started?.turnId
      const perTool = !!AGENT_HOOK_SPECS[agentId].toolStart
      const list = spans.get(terminal.cwd) ?? []
      spans.set(terminal.cwd, list)
      const open = (key: string, tool?: string, startedAt = Infinity) => {
        if (list.some((span) => span.key === key && span.end === undefined)) return
        const turnId = explicitTurn ?? turns.get(session) ?? `unscoped:${sessionId}`
        list.push({ key, session, terminalId, panelId: terminal.panelId, title: terminal.panelId ? panelTitle?.(terminal.panelId) : undefined,
          agentId, sessionId, turnId, ...(tool ? { tool } : {}), start: Math.min(now(), startedAt) })
      }
      // A span that ends, or any completed call (the running count of a whole-
      // turn span), takes a snapshot.
      let snapshot = !!call
      const close = (match: (span: Span) => boolean) => {
        for (const span of list) if (span.end === undefined && match(span)) { span.end = now(); snapshot = true }
      }
      if (event?.kind === 'turn-start') {
        if (!AGENT_HOOK_SPECS[agentId].repeatsTurnStart || !turns.has(session)) turns.set(session, explicitTurn ?? randomUUID())
        if (!perTool) open(JSON.stringify([session, 'turn']))
      }
      const callKey = (tool: AgentToolCall) => JSON.stringify([session, tool.callId ?? tool.name])
      if (started) open(callKey(started), started.name, started.startedAt)
      if (call) close((span) => span.key === callKey(call))
      if (event?.kind === 'turn-end' || event?.kind === 'session-end') {
        if (!explicitTurn || !turns.has(session) || turns.get(session) === explicitTurn) turns.delete(session)
        close((span) => span.session === session)
      }
      if (snapshot) capture(terminal.cwd)
    },
    /** Takes no more snapshots and waits for one that runs: the checkout's
     *  private Git state has one writer, also when its workspace reopens. */
    async dispose(): Promise<void> {
      disposed = true
      await Promise.all([...captures.values()].map((writer) => writer.flush()))
    },
  }
}
