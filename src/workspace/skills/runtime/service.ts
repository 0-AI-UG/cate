// The `skills` capability: the skills in `.cate/skills/`
// and their manifest, their copies in worktree checkouts, the workspace's
// skill sources and the catalog (bundled, curated, crawled). Prompt context
// asks it for the reference an agent gets.

import path from 'node:path'
import { createLogger, type Logger } from '@kernel/log/contract'
import { RpcError, type ChannelEvent } from '@kernel/rpc/contract'
import type { CapabilityImpl } from '@kernel/rpc/runtime'
import { takeSkillOut, skillPlacements, type DocBatch, type WorkspaceDocument } from '@workspace/document/contract'
import {
  CATE_CLI_SKILL,
  parseFrontmatter,
  parseRepo,
  slugifySkillName,
  type SkillEntry,
  type SkillFile,
  type SkillReference,
  type SkillRepoPreview,
  type SkillSources,
  type SkillToInstall,
  type WorkspaceSkill,
  type WorkspaceSkills,
  type skillsCapability,
} from '../contract'
import { prepareBundle, readSkillBundle, skillDir, type BundleFile } from './bundle'
import { listBundledSkills, readBundledSkill } from './bundled'
import { createDirLocks, dirKey, nodeSkillFiles, type SkillFiles } from './files'
import { fetchSkillFiles, type FetchLike } from './githubCrawl'
import { createSkillInstaller } from './installer'
import { createSkillMirror, type DesiredSkills } from './mirror'
import { createSkillsRegistry } from './registry'
import { openSkillSources } from './sources'

export interface SkillsTrust {
  isTrusted(): boolean
  /** Throws `RpcError('untrusted')`. */
  requireTrusted(): void
}

export interface SkillsRuntimeDeps {
  /** Canonical workspace root. */
  root: string
  dataPaths: { skillSources: string }
  trust: SkillsTrust
  /** The workspace's canvases: a skill that is uninstalled leaves them. */
  document: { get(): WorkspaceDocument; apply(op: DocBatch): void }
  /** Agents get the `cate-cli` skill: the CLI is on and the person kept its
   *  instructions on. */
  cliSkillEnabled: () => boolean
  /** The runtime tarball's `skills/` dir (`cate-cli/`, `cate-theme/`). */
  bundledSkillsDir?: string
  fetch?: FetchLike
  /** GitHub token for the crawl (lifts the rate limit, reaches private repos). */
  githubToken?: () => Promise<string | undefined>
  /** Worktree checkouts that get copies of the root's skills. */
  listCheckouts?: () => string[]
  ensureCateGitignore?: (cateDir: string) => Promise<void>
  indexUrl?: string
  log?: Logger
  /** Tests swap in an in-memory filesystem. */
  files?: SkillFiles
}

export type SkillsRuntime = ReturnType<typeof createSkillsRuntime>

const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error))

export function createSkillsRuntime(deps: SkillsRuntimeDeps) {
  const { root, trust } = deps
  const files = deps.files ?? nodeSkillFiles
  const log = deps.log ?? createLogger('skills')
  const stop = new AbortController()
  const fetchImpl: FetchLike = (url, init) => (deps.fetch ?? fetch)(url, {
    ...init,
    signal: init?.signal ? AbortSignal.any([init.signal, stop.signal]) : stop.signal,
  })
  const running = new Set<Promise<unknown>>()
  /** Work that writes: `dispose` waits for it, and none starts after. */
  const work = <A extends unknown[], R>(run: (...args: A) => Promise<R>) => async (...args: A): Promise<R> => {
    if (stop.signal.aborted) throw new RpcError('gone', 'This workspace is closing')
    const job = run(...args)
    running.add(job)
    try { return await job } finally { running.delete(job) }
  }
  const githubToken = deps.githubToken ?? (async () => undefined)
  const withDirs = createDirLocks()
  const installer = createSkillInstaller({ files, withDirs, root })
  const mirror = createSkillMirror({ files, withDirs, log, ensureCateGitignore: deps.ensureCateGitignore })
  const sources = openSkillSources(deps.dataPaths.skillSources)
  const bundled = () => listBundledSkills(files, deps.bundledSkillsDir)
  const registry = createSkillsRegistry({
    fetch: fetchImpl,
    githubToken,
    sources: () => sources.list(),
    removed: () => sources.removed(),
    bundled,
    indexUrl: deps.indexUrl,
    log,
  })

  // ---- The workspace's skills, live ---------------------------------------------

  /** Installs running or failed, by name; the rest is read from disk. */
  const installs = new Map<string, { skill: SkillToInstall; running?: Promise<void>; error?: string }>()
  const listeners = new Set<(state: WorkspaceSkills) => void>()
  let onDisk: WorkspaceSkill[] = []
  let state: WorkspaceSkills = { trusted: trust.isTrusted(), skills: [] }

  const skillPath = (name: string) => path.join(skillDir(root, name), 'SKILL.md')

  function publish(): void {
    const byName = new Map(onDisk.map((skill) => [skill.name, skill]))
    for (const [name, { skill, running, error }] of installs) {
      byName.set(name, {
        ...(byName.get(name) ?? { name, title: skill.name, description: skill.description, path: skillPath(name) }),
        id: skill.id,
        source: skill.source,
        ...(running ? { state: 'installing' } : { state: 'failed', error }),
      })
    }
    const next = { trusted: trust.isTrusted(), skills: [...byName.values()].sort((a, b) => a.title.localeCompare(b.title)) }
    if (JSON.stringify(next) === JSON.stringify(state)) return
    state = next
    for (const listener of [...listeners]) listener(state)
  }

  /** The skill folders of the root, Cate's own among them. */
  async function folders(): Promise<string[]> {
    const dir = path.join(root, '.cate', 'skills')
    const entries = await files.readDir(dir).catch(() => [])
    return entries.filter((entry) => entry.isDirectory && !entry.name.startsWith('.')).map((entry) => entry.name)
  }

  async function readSkill(name: string): Promise<{ title: string; description: string } | null> {
    let text: string
    try { text = await files.readFile(skillPath(name)) } catch { return null }
    const { fm } = parseFrontmatter(text)
    return { title: fm.name || name, description: (fm.description ?? '').replace(/\s+/g, ' ').trim() }
  }

  async function rescan(): Promise<void> {
    if (!trust.isTrusted()) {
      onDisk = []
      publish()
      return
    }
    const rows = new Map((await installer.readManifest()).map((row) => [row.name, row]))
    const found: WorkspaceSkill[] = []
    for (const name of new Set([...await folders(), ...rows.keys()])) {
      if (name === CATE_CLI_SKILL) continue
      const row = rows.get(name)
      const skill = await readSkill(name)
      if (!skill && !row) continue
      found.push({
        name,
        title: skill?.title ?? name,
        description: skill?.description || row?.description || '',
        state: skill ? 'installed' : 'missing',
        path: skillPath(name),
        ...(row ? { id: row.id, source: row.source } : {}),
      })
    }
    onDisk = found
    publish()
  }

  // ---- Copies --------------------------------------------------------------------

  /** Cate's own skill as the root should hold it. */
  async function cateSkill(): Promise<DesiredSkills> {
    if (!deps.bundledSkillsDir || !deps.cliSkillEnabled()) return new Map()
    const own = await readBundledSkill(files, deps.bundledSkillsDir, CATE_CLI_SKILL).catch(() => null)
    return new Map([[CATE_CLI_SKILL, own && prepareBundle(own, CATE_CLI_SKILL)]])
  }

  async function rootSkill(name: string): Promise<readonly BundleFile[] | null | undefined> {
    if (name === CATE_CLI_SKILL && !deps.cliSkillEnabled()) return undefined
    const bundle = await readSkillBundle(files, root, name)
    if (bundle) return bundle.files
    return (await installer.readManifest()).some((row) => row.name === name) ? null : undefined
  }

  async function copies(only?: string): Promise<DesiredSkills> {
    const desired = new Map<string, readonly BundleFile[] | null>()
    for (const name of only === undefined ? new Set([...await folders(), ...(await installer.readManifest()).map((row) => row.name)]) : [only]) {
      const bundle = await rootSkill(name)
      if (bundle !== undefined) desired.set(name, bundle)
    }
    return desired
  }

  const checkouts = (): string[] => (deps.listCheckouts?.() ?? []).filter((checkout) => dirKey(checkout) !== dirKey(root))

  async function syncCheckouts(targets: readonly string[] = checkouts()): Promise<void> {
    if (!targets.length) return
    const desired = await copies()
    for (const checkout of targets) {
      if (stop.signal.aborted) return
      await mirror.sync(checkout, desired)
    }
  }

  /** Brings Cate's copies up to date. Untrusted, it does nothing. */
  async function sync(): Promise<void> {
    if (!trust.isTrusted()) return
    await mirror.sync(root, await cateSkill())
    await syncCheckouts()
  }

  // ---- Installing ------------------------------------------------------------------

  /** The runtime's own copy of a bundled skill, else what its source holds. */
  async function skillFilesOf(skill: SkillToInstall): Promise<SkillFile[]> {
    const own = (await bundled()).find((entry) => entry.id === skill.id)
    if (own && deps.bundledSkillsDir) return readBundledSkill(files, deps.bundledSkillsDir, path.posix.basename(own.source.path))
    return fetchSkillFiles(skill.source, { fetch: fetchImpl, token: await githubToken() })
  }

  async function install(skill: SkillToInstall): Promise<{ name: string }> {
    trust.requireTrusted()
    const name = slugifySkillName(skill.name)
    if (name === CATE_CLI_SKILL) throw new RpcError('rejected', `${name} comes with Cate and is always there`)
    const already = installs.get(name)
    if (already?.running && already.skill.id === skill.id) {
      await already.running
      return { name }
    }
    if (already?.running) throw new RpcError('rejected', `Another skill named ${name} is being installed`)
    const running = (async () => {
      const incoming = await skillFilesOf(skill)
      // Files whose fetch was cut off are missing from it.
      stop.signal.throwIfAborted()
      trust.requireTrusted()
      await deps.ensureCateGitignore?.(path.join(root, '.cate'))
      await installer.install(skill, incoming)
    })()
    installs.set(name, { skill, running })
    publish()
    try {
      await running
      installs.delete(name)
    } catch (error) {
      // An update that failed leaves the skill as it was.
      if (await readSkill(name)) installs.delete(name)
      else installs.set(name, { skill, error: errorText(error) })
      throw error instanceof RpcError ? error : new RpcError('rejected', errorText(error))
    } finally {
      await rescan()
    }
    await syncCheckouts()
    return { name }
  }

  return {
    state: () => state,
    subscribe(listener: (next: WorkspaceSkills) => void): () => void {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    rescan,
    install: work(install),
    sync: work(sync),
    /** The skills every agent gets, whatever it is connected to. */
    automatic: (): readonly string[] => (trust.isTrusted() && deps.cliSkillEnabled() ? [CATE_CLI_SKILL] : []),
    /** Changes when the skill is installed or removed. */
    mark: (name: string): string => (state.skills.find((skill) => skill.name === name)?.state === 'installed' ? 'installed' : ''),
    syncCheckout: work(async (checkout: string): Promise<void> => {
      if (trust.isTrusted()) await syncCheckouts([checkout])
    }),

    /** Trusted work, at open and once trust is granted: Cate's copies, and
     *  the files of listed skills this machine does not have. */
    restore: work(async (): Promise<void> => {
      await rescan()
      await sync()
      for (const { name, description, id, source } of state.skills.filter((skill) => skill.state === 'missing')) {
        if (stop.signal.aborted) return
        if (!id || !source) continue
        await install({ id, name, description, source })
          .catch((error) => log.warn('could not restore the skill %s: %s', name, errorText(error)))
      }
    }),

    /** Removes a skill from the workspace: its files, its row, its copies and
     *  everywhere the canvases hold it, whoever asked. */
    uninstall: work(async (name: string): Promise<void> => {
      trust.requireTrusted()
      if (name === CATE_CLI_SKILL) throw new RpcError('rejected', `${name} comes with Cate and is always there`)
      if (installs.get(name)?.running) throw new RpcError('rejected', 'This skill is being installed')
      const failed = installs.get(name)
      const known = onDisk.some((skill) => skill.name === name)
      // A failed install left nothing behind to remove.
      if (known) await installer.uninstall(name)
      else if (!failed) throw new RpcError('gone', `No skill named ${name}`)
      installs.delete(name)
      const doc = deps.document.get()
      const placed = skillPlacements(doc, name)
      if (placed.length) deps.document.apply({ kind: 'batch', changes: placed.flatMap(({ id }) => takeSkillOut(doc, id, name)) })
      await rescan()
      await syncCheckouts()
    }),

    /** What an agent started in `cwd` (default the root) is told of a skill.
     *  In a checkout it gets the copy there, brought up to date first. */
    reference: work(async (name: string, cwd: string = root): Promise<SkillReference> => {
      const gone: SkillReference = { description: '', path: null }
      if (!trust.isTrusted()) return gone
      if (name === CATE_CLI_SKILL) await mirror.sync(root, await cateSkill(), name)
      const checkout = checkouts().find((dir) => dirKey(dir) === dirKey(cwd))
      if (checkout) await mirror.sync(checkout, await copies(name), name)
      const here = checkout || dirKey(cwd) === dirKey(root)
        ? await files.stat(path.join(skillDir(cwd, name), 'SKILL.md')).then((stat) => stat.isFile, () => false)
        : false
      const skill = await readSkill(name)
      return {
        description: skill?.description ?? '',
        path: here ? `.cate/skills/${name}/SKILL.md` : skill ? skillPath(name) : null,
      }
    }),

    async index(refresh = false): Promise<SkillEntry[]> {
      if (refresh) registry.refresh()
      return (await registry.getMergedIndex()).filter((entry) => slugifySkillName(entry.name) !== CATE_CLI_SKILL)
    },

    listSources: async (): Promise<SkillSources> => ({ sources: await registry.sourceStates(), removed: sources.removed() }),

    async previewSource(repo: string, opts?: { ref?: string; path?: string }): Promise<SkillRepoPreview> {
      try {
        const { owner, name } = parseRepo(repo)
        return await registry.preview({ repo: `${owner}/${name}`, ref: opts?.ref, path: opts?.path })
      } catch (err) {
        throw new RpcError('rejected', errorText(err))
      }
    },

    addSource(repo: string, opts?: { ref?: string; path?: string }): void {
      try {
        sources.add(repo, opts)
      } catch (err) {
        throw new RpcError('rejected', errorText(err))
      }
    },

    removeSource: work(async (repo: string): Promise<void> => {
      sources.remove(repo, await registry.isCates(repo))
    }),

    restoreSources: (): void => sources.restore(),

    /** Ends the work that runs; nothing is written after it. */
    async dispose(): Promise<void> {
      stop.abort()
      listeners.clear()
      await Promise.allSettled([...running])
      await sources.file.flush()
      sources.file.dispose()
    },
  }
}

export function skillsCapabilityImpl(service: SkillsRuntime): CapabilityImpl<typeof skillsCapability> {
  return {
    index: (params) => service.index(params?.refresh === true),
    rescan: () => service.rescan(),
    install: ({ skill }) => service.install(skill),
    uninstall: ({ name }) => service.uninstall(name),
    listSources: () => service.listSources(),
    previewSource: ({ repo, ref, path: subdir }) => service.previewSource(repo, { ref, path: subdir }),
    addSource: ({ repo, ref, path: subdir }) => service.addSource(repo, { ref, path: subdir }),
    removeSource: ({ repo }) => service.removeSource(repo),
    restoreSources: () => service.restoreSources(),
    installed(_params, sink) {
      let rev = 0
      const emit = (event: ChannelEvent<WorkspaceSkills, Partial<WorkspaceSkills>>) => sink.emit(event)
      emit({ kind: 'snapshot', rev, snapshot: service.state() })
      return service.subscribe((next) => emit({ kind: 'change', rev: ++rev, change: next }))
    },
  }
}
