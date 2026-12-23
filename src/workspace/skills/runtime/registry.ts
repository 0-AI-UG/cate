// The catalog: skills bundled with the runtime, the curated index (a CI-built
// `skills-index.json`, cached) and a live crawl of the workspace's sources.
// Deduplicated by repo and path; earlier feeds win.

import type { Logger } from '@kernel/log/contract'
import { slugifySkillName, type SkillEntry, type SkillRepoPreview, type SkillSource, type SkillSourceState } from '../contract'
import { fetchWithTimeout, listSkillsInRepo, type FetchLike } from './githubCrawl'

/** The branch the skills-index workflow publishes to every day. */
export const CURATED_INDEX_URL = 'https://raw.githubusercontent.com/0-AI-UG/cate/skills-index/skills-index.json'

const CURATED_TTL_MS = 30 * 60 * 1000
const USER_TTL_MS = 10 * 60 * 1000

interface IndexFile {
  generatedAt?: string
  skills?: SkillEntry[]
}

export interface SkillsRegistryDeps {
  fetch: FetchLike
  githubToken: () => Promise<string | undefined>
  sources: () => SkillSource[]
  /** Cate's repos the workspace took out. */
  removed: () => readonly string[]
  bundled: () => Promise<SkillEntry[]>
  indexUrl?: string
  log: Logger
  now?: () => number
}

export function createSkillsRegistry(deps: SkillsRegistryDeps) {
  const now = deps.now ?? Date.now
  const indexUrl = deps.indexUrl ?? CURATED_INDEX_URL
  let curatedCache: { at: number; entries: SkillEntry[] } | null = null
  const crawls = new Map<string, { at: number; token: string | undefined; entries: Promise<SkillEntry[]> }>()

  // The index committed in the repo, used until the remote one is reachable,
  // so curated skills work offline.
  const seedEntries = async (): Promise<SkillEntry[]> => {
    const { default: seedIndex } = await import('../../../../registry/skills-index.json')
    return ((seedIndex as IndexFile).skills ?? []).map((s) => ({ ...s, provenance: 'curated' as const }))
  }

  async function fetchCurated(): Promise<SkillEntry[]> {
    const res = await fetchWithTimeout(deps.fetch, indexUrl, { 'Accept': 'application/json', 'User-Agent': 'Cate-skills' })
    if (!res.ok) throw new Error(`HTTP ${res.status}`)
    const data = (await res.json()) as IndexFile
    return (Array.isArray(data.skills) ? data.skills : []).map((s) => ({ ...s, provenance: 'curated' as const }))
  }

  async function loadCurated(): Promise<SkillEntry[]> {
    if (curatedCache && now() - curatedCache.at < CURATED_TTL_MS) return curatedCache.entries
    try {
      const entries = await fetchCurated()
      curatedCache = { at: now(), entries }
      return entries
    } catch (err) {
      // Cache the fallback for the TTL so we don't re-hit (and re-log) each call.
      const entries = curatedCache?.entries ?? await seedEntries()
      deps.log.info('curated index unavailable, using bundled seed: %s', String(err).split('\n')[0])
      curatedCache = { at: now(), entries }
      return entries
    }
  }

  /** A repo's skills, crawled once per `USER_TTL_MS`, a failure too; `fresh`
   *  crawls again. The caller's source names them. */
  async function crawl(source: SkillSource, fresh = false): Promise<SkillEntry[]> {
    const token = await deps.githubToken()
    const key = JSON.stringify([source.repo.toLowerCase(), source.ref, source.path])
    let hit = crawls.get(key)
    if (fresh || !hit || hit.token !== token || now() - hit.at >= USER_TTL_MS) {
      hit = { at: now(), token, entries: listSkillsInRepo(source, { fetch: deps.fetch, token }) }
      crawls.set(key, hit)
      hit.entries.catch((err: unknown) => deps.log.warn('live crawl failed for %s: %O', source.repo, err))
    }
    return (await hit.entries).map((entry) => ({ ...entry, id: `${source.id}/${slugifySkillName(entry.name)}`, sourceId: source.id }))
  }

  async function loadUserLive(): Promise<SkillEntry[]> {
    return (await Promise.all(deps.sources().map((source) => crawl(source).catch(() => [])))).flat()
  }

  /** The sources, each with why its crawl failed, if so. */
  async function sourceStates(): Promise<SkillSourceState[]> {
    return Promise.all(deps.sources().map((source) => crawl(source).then(
      () => source,
      (err: unknown) => ({ ...source, error: err instanceof Error ? err.message : String(err) }),
    )))
  }

  /** What a repo holds, read now; adding it next does not read it again. */
  async function preview(repo: Omit<SkillSource, 'id'>): Promise<SkillRepoPreview> {
    const [entries, index] = await Promise.all([crawl({ id: '', ...repo }, true), getMergedIndex()])
    const known = new Set(index.map(dedupeKey))
    return {
      repo: repo.repo,
      stars: entries[0]?.stars,
      updatedAt: entries[0]?.updatedAt,
      skills: entries.map((entry) => ({ name: entry.name, description: entry.description, source: entry.source, inCatalog: known.has(dedupeKey(entry)) })),
    }
  }

  const dedupeKey = (e: SkillEntry): string => `${e.source.repo.toLowerCase()}#${e.source.path}`

  async function getMergedIndex(): Promise<SkillEntry[]> {
    const [bundled, curated, user] = await Promise.all([deps.bundled(), loadCurated(), loadUserLive()])
    const removed = new Set(deps.removed().map((repo) => repo.toLowerCase()))
    const seen = new Set<string>()
    const out: SkillEntry[] = []
    for (const e of [...bundled, ...curated, ...user]) {
      const k = dedupeKey(e)
      if (seen.has(k) || removed.has(e.source.repo.toLowerCase())) continue
      seen.add(k)
      out.push(e)
    }
    return out
  }

  /** Whether Cate brings the repo itself. */
  async function isCates(repo: string): Promise<boolean> {
    const [bundled, curated] = await Promise.all([deps.bundled(), loadCurated()])
    return [...bundled, ...curated].some((e) => e.source.repo.toLowerCase() === repo.toLowerCase())
  }

  function refresh(): void {
    curatedCache = null
    crawls.clear()
  }

  return { getMergedIndex, sourceStates, preview, isCates, refresh }
}
