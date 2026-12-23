// The workspace's skill sources (`<data>/skills/sources.json`): repos to crawl
// on top of the curated index, and the repos of Cate's it took out.

import { randomUUID } from 'node:crypto'
import { createJsonStateFile, type JsonStateFile } from '@kernel/state/node'
import { parseRepo, type SkillSource } from '../contract'

interface SkillSourcesState {
  sources: SkillSource[]
  /** Cate's repos left out of the catalog, `owner/name` as it names them. What
   *  is removed is kept, not what is left, so repos Cate adds later show up. */
  removed: string[]
}

export interface SkillSourcesFile {
  list(): SkillSource[]
  removed(): string[]
  /** "owner/name" or a GitHub URL; throws on an invalid repo. A repo of Cate's
   *  that was removed is only put back. */
  add(repo: string, opts?: { ref?: string; path?: string }): void
  /** Drops the workspace's sources in `repo`; one of `cates` is left out too. */
  remove(repo: string, cates: boolean): void
  restore(): void
  readonly file: JsonStateFile<SkillSourcesState>
}

const sameRepo = (a: string, b: string): boolean => a.toLowerCase() === b.toLowerCase()

export function openSkillSources(file: string): SkillSourcesFile {
  const store = createJsonStateFile<SkillSourcesState>({
    file,
    defaults: { sources: [], removed: [] },
    normalize: (parsed, defaults) => {
      if (!parsed || typeof parsed !== 'object') return defaults
      const raw = (parsed as Partial<SkillSourcesState>).sources
      const sources = Array.isArray(raw)
        ? raw.filter((s): s is SkillSource => !!s && typeof s === 'object' && typeof s.id === 'string' && typeof s.repo === 'string')
        : []
      const out = (parsed as Partial<SkillSourcesState>).removed
      return { sources, removed: Array.isArray(out) ? out.filter((repo) => typeof repo === 'string') : [] }
    },
  })
  store.load()
  return {
    file: store,
    list: () => store.get().sources,
    removed: () => store.get().removed,
    add(repo, opts) {
      const { owner, name } = parseRepo(repo)
      const normalizedRepo = `${owner}/${name}`
      if (store.get().removed.some((one) => sameRepo(one, normalizedRepo))) {
        store.update((cur) => ({ ...cur, removed: cur.removed.filter((one) => !sameRepo(one, normalizedRepo)) }))
        return
      }
      if (store.get().sources.some((s) => sameRepo(s.repo, normalizedRepo) && (s.path ?? '') === (opts?.path ?? ''))) return
      const source: SkillSource = {
        id: randomUUID(),
        repo: normalizedRepo,
        ...(opts?.ref ? { ref: opts.ref } : {}),
        ...(opts?.path ? { path: opts.path } : {}),
      }
      store.update((cur) => ({ ...cur, sources: [...cur.sources, source] }))
    },
    remove(repo, cates) {
      store.update((cur) => ({
        ...cur,
        sources: cur.sources.filter((s) => !sameRepo(s.repo, repo)),
        removed: cates && !cur.removed.some((one) => sameRepo(one, repo)) ? [...cur.removed, repo] : cur.removed,
      }))
    },
    restore() {
      store.update((cur) => ({ ...cur, removed: [] }))
    },
  }
}
