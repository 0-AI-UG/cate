// Git evidence for recorded patches. The agents service owns the records and
// their lifetime; the repository owns reading Git, snapshotting the working
// tree and matching commit evidence.
import { copyFile, lstat, mkdir, readFile, readlink, rm, stat } from 'node:fs/promises'
import path from 'node:path'
import { writeJsonAtomic } from '@kernel/state/node'
import { parseReviewPatch, type GitDiffHunk, type GitCommitSummary } from '../contract'

export interface TrackedPatch {
  key: string
  path: string
  oldPath?: string
  hunks: GitDiffHunk[]
  createdAt: string
  /** Captured only after the edit was verified against this HEAD. */
  baseCommit?: string
  commit?: GitCommitSummary
}
export interface PatchEvidence {
  commit?: GitCommitSummary
  uncommitted: boolean
  reverted?: boolean
}
export interface PatchHistory {
  /** What changed in `cwd` since the last snapshot kept in `dir`, as one
   *  unified patch relative to `cwd`. The first call only records the
   *  baseline and returns '', as does a folder that is not a Git checkout. `dir` holds a private index and object store,
   *  so the checkout's own index and objects are never written. What
   *  Git itself put there (undoing an edit, a switch, pull, merge, rebase or
   *  reset) is left out, commits made meanwhile are not; without a reflog
   *  that cannot be told once HEAD moved, and all of it is in. A file too large to diff comes as a header without hunks, one Git
   *  cannot read is skipped. When it fails, what changed is in the next one,
   *  or the private state was broken and the next one is a new baseline. */
  snapshot(cwd: string, dir: string): Promise<string>
  capture(cwd: string, files: Omit<TrackedPatch, 'key' | 'createdAt'>[]): Promise<string | undefined>
  reconcile(cwd: string, patches: TrackedPatch[]): Promise<Map<string, PatchEvidence>>
}

function blocks(hunks: GitDiffHunk[]): string[][] {
  const result: string[][] = []
  for (const hunk of hunks) {
    let block: string[] = []
    for (const line of hunk.lines) {
      if (line.kind === 'add' || line.kind === 'delete') block.push(`${line.kind}:${line.text}`)
      else if (block.length) { result.push(block); block = [] }
    }
    if (block.length) result.push(block)
  }
  return result
}

/** Match reported changes, independent of context length and line shifts.
 * Never equate patches merely because they touched the same path. */
function containsBlocks(actual: string[][], hunks: GitDiffHunk[]): boolean {
  const wanted = blocks(hunks)
  return wanted.length > 0 && wanted.every((block) => actual.some((candidate) =>
    candidate.some((_, start) => block.every((line, offset) => candidate[start + offset] === line))))
}

const DIFF_FLAGS = ['--no-ext-diff', '--no-textconv', '--no-renames', '--src-prefix=a/', '--dst-prefix=b/']
/** A larger file in a snapshot is listed without its lines. */
const SNAPSHOT_FILE_MAX = '2m'
const DIFF_BATCH_SIZE = 128
const HISTORY_BATCH_MIN = 8

function filePaths(file: Pick<TrackedPatch, 'path' | 'oldPath'>): string[] {
  return file.oldPath && file.oldPath !== file.path ? [file.oldPath, file.path].sort() : [file.path]
}

/** With renames disabled, the NUL-delimited raw paths precede the patches in
 * the same order. Use the raw names so spaces, quotes and newlines stay literal. */
function diffByPath(raw: string): Map<string, string> {
  if (!raw) return new Map()
  const boundary = raw.indexOf('\0\0')
  const entries = raw.slice(0, boundary).split('\0')
  const patches = raw.slice(boundary + 2).split(/\n(?=diff --git )/)
  // Unmerged paths and type changes can emit a different number of patches
  // than raw entries, so they use the path-specific fallback.
  if (boundary < 0 || entries.length !== patches.length * 2 || !patches[0].startsWith('diff --git ') ||
      entries.some((entry, index) => index % 2 === 0 && !/^:[^\n]+ [ADM]$/.test(entry))) {
    throw new Error('Unexpected format for batched Git diff')
  }
  return new Map(patches.map((patch, index) => [entries[index * 2 + 1], patch + '\n']))
}

/** The sections of `patch` whose path `keep` wants. A quoted name is kept: it
 *  is not worth decoding here. */
function patchWhere(patch: string, keep: (name: string, deleted: boolean) => boolean): string {
  return patch.split(/^(?=diff --git )/m).filter((section) => {
    // Without renames the header names one path twice: `a/<path> b/<path>`.
    const header = section.slice('diff --git '.length, section.indexOf('\n'))
    return header.startsWith('"') || keep(header.slice(2, (header.length - 1) / 2), /^.*\ndeleted file mode /.test(section))
  }).join('')
}

/** Where a snapshot left off: the tree it answered up to, HEAD, and how long
 *  HEAD's reflog was. */
interface SnapshotState { tree: string; head: string; log: number }
interface HeadStep { commit: string; message: string }

/** What moved HEAD since `previous`, oldest first; null when the reflog cannot
 *  say (none is kept, or it was rewritten). */
async function headSteps(logFile: string, previous: SnapshotState): Promise<HeadStep[] | null> {
  const log = await readFile(logFile).catch(() => null)
  if (!log || log.length < previous.log) return null
  const lines = log.subarray(previous.log).toString('utf8').split('\n').filter(Boolean)
  if (lines.length && !(previous.head ? lines[0].startsWith(`${previous.head} `) : /^0+ /.test(lines[0]))) return null
  return lines.map((line) => ({ commit: line.split(' ', 2)[1], message: line.slice(line.indexOf('\t') + 1) }))
}

async function untrackedPatch(absolute: string): Promise<string> {
  try {
    const content = (await lstat(absolute)).isSymbolicLink() ? await readlink(absolute) : await readFile(absolute, 'utf8')
    return `@@ -0,0 +1 @@\n${content.split('\n').map((line) => '+' + line).join('\n')}`
  } catch (error) { if ((error as NodeJS.ErrnoException).code === 'ENOENT') return ''; throw error }
}

export function createPatchHistory(deps: { read(cwd: string, args: string[], env?: Record<string, string>): Promise<string> }): PatchHistory {
  // One shared result per checkout. Idle polling stats the recorded paths but
  // does not reload patches or walk commit history. Concurrent callers coalesce.
  const caches = new Map<string, { key: string; result: Map<string, PatchEvidence> }>()
  const pending = new Map<string, Promise<Map<string, PatchEvidence>>>()
  const head = (cwd: string) => deps.read(cwd, ['rev-parse', '--verify', 'HEAD']).then((value) => value.trim())
  const workingDiff = async (cwd: string, base: string, file: Pick<TrackedPatch, 'path' | 'oldPath'>, read = (args: string[]) => deps.read(cwd, args)) => {
    const patch = await read(['--literal-pathspecs', 'diff', ...DIFF_FLAGS, base, '--', ...filePaths(file)])
    if (patch.trim()) return patch
    const exists = await read(['cat-file', '-e', `${base}:${file.path}`]).then(() => true, () => false)
    if (exists) return patch
    return untrackedPatch(path.join(cwd, file.path))
  }
  /** `patch` (from `previous` to `tree`) without the files Git itself put at
   *  their HEAD content. */
  const withoutMoves = async (git: (args: string[]) => Promise<string>, patch: string, previous: SnapshotState, current: string, tree: string, logFile: string) => {
    const steps = await headSteps(logFile, previous) ?? (previous.head === current ? [] : null)
    if (!steps) return patch
    const names = async (args: string[]) => new Set((await git([...args, '--name-only', '-z', '--relative'])).split('\0'))
    const differing = (from: string, to: string, ...flags: string[]) => names(['diff', ...DIFF_FLAGS, ...flags, from, to])
    // A merge that stopped on conflicts has put the other side's files there.
    const merging = (await git(['rev-parse', '-q', '--verify', 'MERGE_HEAD']).catch(() => '')).trim()
    const [fromHead, fromMerge, unversioned] = await Promise.all([
      differing(current, tree),
      merging ? differing(merging, tree) : null,
      previous.head ? differing(previous.head, previous.tree, '--diff-filter=A') : null,
    ])
    // Commits made meanwhile hold edits, if they are still in HEAD: not
    // switched or reset away from, or rewritten by a rebase.
    const committed = new Set<string>()
    for (const [index, { commit, message }] of steps.entries()) {
      if (!/^commit\b|^\S.* \(continue\):/.test(message)) continue
      const kept = steps.slice(index + 1).some((step) => /^(rebase|pull)\b.* \((start|pick|finish)\):/.test(step.message))
        || await git(['merge-base', '--is-ancestor', commit, current]).then(() => true, () => false)
      // Of a merge, only what differs from both sides: its resolved conflicts.
      if (kept) for (const name of await names(['diff-tree', '-r', '-c', '--root', '--no-commit-id', ...DIFF_FLAGS, commit])) committed.add(name)
    }
    return patchWhere(patch, (name, deleted) => committed.has(name)
      || (fromHead.has(name) && (!fromMerge || fromMerge.has(name)))
      // HEAD never had it, so nothing of Git's removed it.
      || (deleted && (!unversioned || unversioned.has(name))))
  }
  const diffBatch = (base: string, batch: string[], mode: string[], read: (args: string[]) => Promise<string>) =>
    read(['--literal-pathspecs', 'diff', ...mode, ...DIFF_FLAGS, '--no-color', '--submodule=short', '--raw', '-z', '--patch', base, '--', ...batch]).then((raw) => {
      const diffs = diffByPath(raw)
      if ([...diffs.keys()].some((name) => !batch.includes(name))) throw new Error('Git diff answered for another path')
      return diffs
    })
  /** `workingDiff` of many paths at once, by path. Throws when they need the
   *  path-specific one. */
  const workingBatch = async (cwd: string, base: string, batch: string[], read: (args: string[]) => Promise<string>) => {
    const working = await diffBatch(base, batch, [], read)
    const unchanged = batch.filter((file) => !working.has(file))
    if (unchanged.length) {
      const tracked = new Set((await read(['--literal-pathspecs', 'ls-tree', '-r', '-z', '--name-only', base, '--', ...unchanged])).split('\0'))
      const untracked = unchanged.filter((file) => !tracked.has(file))
      const content = await Promise.all(untracked.map((file) => untrackedPatch(path.join(cwd, file))))
      untracked.forEach((file, index) => { if (content[index]) working.set(file, content[index]) })
    }
    return working
  }
  const forFile = (diffs: Map<string, string>, paths: string[]) => paths.map((name) => diffs.get(name) ?? '').join('')
  return {
    async snapshot(cwd, dir) {
      const located = await deps.read(cwd, ['rev-parse', '--path-format=absolute', '--git-common-dir', '--git-path', 'index', '--git-path', 'logs/HEAD']).catch(() => '')
      if (!located) return '' // Not a Git checkout: nothing to compare.
      const [commonDir, checkoutIndex, logFile] = located.trim().split('\n')
      const index = path.join(dir, 'index')
      const objects = path.join(dir, 'objects')
      const env = { GIT_INDEX_FILE: index, GIT_OBJECT_DIRECTORY: objects, GIT_ALTERNATE_OBJECT_DIRECTORIES: path.join(commonDir, 'objects') }
      const git = (args: string[]) => deps.read(cwd, args, env)
      // The tree the last snapshot answered up to: the index may be ahead of
      // it, when the diff that followed failed.
      const stateFile = path.join(dir, 'snapshot.json')
      const previous = await readFile(stateFile, 'utf8').then((raw) => JSON.parse(raw) as SnapshotState).catch(() => null)
      // Read before the tree: a commit after this is seen as a moved HEAD next time.
      const log = await stat(logFile).then((s) => s.size, () => 0)
      const current = await head(cwd).catch(() => '')
      if (!previous) {
        await rm(dir, { recursive: true, force: true })
        await mkdir(objects, { recursive: true })
        // Starting from the checkout's index reuses its stat cache.
        await copyFile(checkoutIndex, index).catch(() => undefined)
      }
      try {
        // Snapshots of a checkout run one at a time, so a lock is a dead one's.
        await rm(`${index}.lock`, { force: true })
        // Fails over any file it cannot read, having added the others.
        await git(['add', '-A', '--ignore-errors']).catch(() => undefined)
        const tree = (await git(['write-tree'])).trim()
        const diff = (fileMax: string) => git(['-c', `core.bigFileThreshold=${fileMax}`, '-c', 'core.quotePath=false',
          'diff', ...DIFF_FLAGS, '--no-color', '--submodule=short', '--relative', previous!.tree, tree])
        let patch = previous && previous.tree !== tree ? await diff(SNAPSHOT_FILE_MAX).catch((error: NodeJS.ErrnoException) => {
          if (error.code !== 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') throw error
          return diff('1') // Too much together: only which files.
        }) : ''
        if (patch && current) patch = await withoutMoves(git, patch, previous!, current, tree, logFile)
        await writeJsonAtomic(stateFile, { tree, head: current, log } satisfies SnapshotState)
        return patch
      } catch (error) {
        // Broken private state never heals: without `stateFile` the next
        // snapshot starts over.
        if (!(await git(['cat-file', '-e', `${previous?.tree}^{tree}`]).then(() => git(['write-tree'])).then(() => true, () => false))) {
          await rm(stateFile, { force: true })
        }
        throw error
      }
    },
    async capture(cwd, files) {
      try {
        const base = await head(cwd)
        // A baseline is valid only for files whose reported edit is currently
        // represented. Ingestion may race a commit or another agent's write.
        const read = (args: string[]) => deps.read(cwd, args)
        for (let start = 0; start < files.length; start += DIFF_BATCH_SIZE) {
          const batch = files.slice(start, start + DIFF_BATCH_SIZE)
          const working = await workingBatch(cwd, base, [...new Set(batch.flatMap(filePaths))], read).catch(() => null)
          for (const file of batch) {
            const patch = working ? forFile(working, filePaths(file)) : await workingDiff(cwd, base, file)
            if (!containsBlocks(blocks(parseReviewPatch(patch)), file.hunks)) return
          }
        }
        return base
      } catch { return undefined } // No commit yet, or Git failed: kept without a baseline.
    },
    async reconcile(cwd, patches) {
      const running = pending.get(cwd)
      if (running) { await running; return this.reconcile(cwd, patches) }
      const task = (async () => {
        const result = new Map<string, PatchEvidence>()
        if (!patches.length) return result
        let current: string
        try { current = await head(cwd) } catch { return result }
        const paths = [...new Set(patches.flatMap(filePaths))].sort()
        const stamps = await Promise.all(paths.map(async (file) => {
          try { const s = await lstat(path.join(cwd, file)); return [file, s.mtimeMs, s.ctimeMs, s.size, s.ino] }
          catch (error) { if ((error as NodeJS.ErrnoException).code === 'ENOENT') return [file, null]; throw error }
        }))
        const index = await deps.read(cwd, ['rev-parse', '--git-path', 'index']).then((value) => stat(path.resolve(cwd, value.trim())).then((s) => [s.mtimeMs, s.ctimeMs, s.size]), () => null).catch(() => null)
        const refs = await deps.read(cwd, ['for-each-ref', '--format=%(objectname)'])
        const key = JSON.stringify([current, refs, index, patches.map((file) => file.key), stamps])
        const cached = caches.get(cwd)
        if (cached?.key === key) return cached.result
        const reads = new Map<string, Promise<string>>()
        const read = (args: string[]) => {
          const key = JSON.stringify(args)
          let promise = reads.get(key)
          if (!promise) { promise = deps.read(cwd, args); reads.set(key, promise) }
          return promise
        }
        const workingPatches = new Map<string, string>()
        const stagedPatches = new Map<string, string>()
        const batched = new Set<string>()
        for (let start = 0; start < paths.length; start += DIFF_BATCH_SIZE) {
          const batch = paths.slice(start, start + DIFF_BATCH_SIZE)
          try {
            const [working, staged] = await Promise.all([workingBatch(cwd, current, batch, read), diffBatch(current, batch, ['--cached'], read)])
            for (const [file, patch] of working) workingPatches.set(file, patch)
            for (const [file, patch] of staged) stagedPatches.set(file, patch)
            for (const file of batch) batched.add(file)
          } catch { /* Preserve per-file evidence if this Git output cannot be batched. */ }
        }
        let oldest = Infinity
        for (const file of patches) {
          const date = Date.parse(file.createdAt)
          if (Number.isFinite(date)) oldest = Math.min(oldest, date)
        }
        // --all can include other branches even when the captured baseline is HEAD.
        const onlyCurrentRef = refs.trim().split('\n').every((ref) => !ref || ref === current)
        const rangeFor = (base?: string) => base ? [`${base}..${current}`] : [current]
        const sinceFor = (base?: string, option = '--since') => !base && Number.isFinite(oldest)
          ? [`${option}=${new Date(oldest - 86_400_000).toISOString()}`] : []
        const pathsByBase = new Map<string | undefined, Set<string>>()
        for (const file of patches) {
          if (file.commit || (file.baseCommit === current && onlyCurrentRef)) continue
          let names = pathsByBase.get(file.baseCommit)
          if (!names) { names = new Set(); pathsByBase.set(file.baseCommit, names) }
          for (const name of filePaths(file)) names.add(name)
        }
        const noHistory = new Map<string | undefined, Set<string>>()
        for (const [base, names] of pathsByBase) {
          if (names.size < HISTORY_BATCH_MIN) continue
          const paths = [...names].sort()
          const absent = new Set<string>()
          noHistory.set(base, absent)
          for (let start = 0; start < paths.length; start += DIFF_BATCH_SIZE) {
            const batch = paths.slice(start, start + DIFF_BATCH_SIZE)
            try {
              // Only use this walk to exclude paths. Full history and separate
              // merge diffs give a superset of the path-specific commit walk.
              const raw = await read(['--literal-pathspecs', 'log', '--all', '--full-history', '-m', '--format=',
                '--name-only', '-z', '--no-color', '--no-show-signature', ...DIFF_FLAGS,
                ...sinceFor(base, '--since-as-filter'), ...rangeFor(base), '--', ...batch])
              const changed = raw.split('\0').filter(Boolean)
              const requested = new Set(batch)
              const touched = new Set<string>()
              let valid = true
              for (const name of changed) {
                let matched = requested.has(name)
                if (matched) touched.add(name)
                for (let slash = name.lastIndexOf('/'); slash > 0; slash = name.lastIndexOf('/', slash - 1)) {
                  const parent = name.slice(0, slash)
                  if (requested.has(parent)) { matched = true; touched.add(parent) }
                }
                if (!matched) { valid = false; break }
              }
              if (valid) for (const name of batch) if (!touched.has(name)) absent.add(name)
            } catch { /* Try the original path-specific history below. */ }
          }
        }
        const parsed = new Map<string, string[][]>()
        const matches = (raw: string, hunks: GitDiffHunk[]) => {
          if (!raw) return false
          let actual = parsed.get(raw)
          if (!actual) { actual = blocks(parseReviewPatch(raw)); parsed.set(raw, actual) }
          return containsBlocks(actual, hunks)
        }
        for (const file of patches) {
          try {
            const names = filePaths(file)
            const args = ['--', ...names]
            const inBatch = names.every((name) => batched.has(name))
            const working = inBatch ? forFile(workingPatches, names) : await workingDiff(cwd, current, file, read)
            const staged = inBatch ? forFile(stagedPatches, names) : await read(['--literal-pathspecs', 'diff', '--cached', ...DIFF_FLAGS, current, ...args])
            const uncommitted = matches(working, file.hunks) || matches(staged, file.hunks)
            let commit: GitCommitSummary | undefined = file.commit
            let parent: string | undefined
            const absent = noHistory.get(file.baseCommit)
            const log = commit || (file.baseCommit === current && onlyCurrentRef) || names.every((name) => absent?.has(name)) ? ''
              : await read(['--literal-pathspecs', 'log', '--all', '--reverse', '--format=%H%x00%s%x00%cI',
                ...sinceFor(file.baseCommit), ...rangeFor(file.baseCommit), ...args])
            for (const entry of log.trim().split('\n').filter(Boolean)) {
              const [hash, message, date] = entry.split('\0')
              if (!file.baseCommit && Number.isFinite(Date.parse(file.createdAt)) && Date.parse(date) < Math.floor(Date.parse(file.createdAt) / 1000) * 1000) continue
              const patch = await read(['--literal-pathspecs', 'show', '--format=', ...DIFF_FLAGS, hash, ...args])
              if (!matches(patch, file.hunks)) continue
              commit = { hash, message, date }
              break
            }
            if (commit && !file.baseCommit) parent = await read(['rev-parse', `${commit.hash}^`]).then((value) => value.trim()).catch(() => undefined)
            const baseline = file.baseCommit ?? parent
            // Missing evidence is retained. Only an exact return to a known
            // baseline proves this file's contribution was fully reverted.
            const reachable = commit ? await read(['merge-base', '--is-ancestor', commit.hash, current]).then(() => true, () => false) : true
            const onOtherBranch = commit && !reachable ? !!(await read(['for-each-ref', `--contains=${commit.hash}`, '--format=%(objectname)'])).trim() : false
            const ancestor = baseline && !onOtherBranch && (baseline === current ||
              await read(['merge-base', '--is-ancestor', baseline, current]).then(() => true, () => false))
            const reverted = baseline && ancestor
              ? !(baseline === current ? working : await workingDiff(cwd, baseline, file, read)).trim()
                && (!staged.trim() || (baseline !== current && !(await read(['--literal-pathspecs', 'diff', '--cached', ...DIFF_FLAGS, baseline, ...args])).trim()))
              : false
            result.set(file.key, { ...(commit ? { commit } : {}), uncommitted: !commit && uncommitted, ...(reverted ? { reverted: true } : {}) })
          } catch {
            // Rewritten or unavailable Git history is not proof of a revert.
            result.set(file.key, { uncommitted: false })
          }
        }
        caches.set(cwd, { key, result })
        return result
      })()
      pending.set(cwd, task)
      try { return await task } finally { if (pending.get(cwd) === task) pending.delete(cwd) }
    },
  }
}
