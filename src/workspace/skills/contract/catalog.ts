// The skills menu's model: the catalog searched, filtered and ordered, and
// grouped by repository. Pure.

import { slugifySkillName, type SkillEntry, type SkillToInstall, type WorkspaceSkill } from './types'

/** The lowercase words of a search; every one must match. */
export function skillSearchTerms(query: string): string[] {
  return query.trim().toLowerCase().split(/\s+/).filter(Boolean)
}

const matches = (terms: readonly string[], ...texts: (string | undefined)[]): boolean => {
  if (!terms.length) return true
  const text = texts.join(' ').toLowerCase()
  return terms.every((term) => text.includes(term))
}

/** What the catalog's repositories are ordered by. */
export type SkillOrder = 'stars' | 'updated' | 'name'

/** What of the catalog to show. */
export interface SkillFilter {
  order: SkillOrder
  /** Only this repository (`owner/name`). */
  repo?: string
  /** Only those changed in the last `RECENT_DAYS`. */
  recent?: boolean
  /** Not those the workspace has. */
  hideAdded?: boolean
}

export const NO_SKILL_FILTER: SkillFilter = { order: 'stars' }
export const RECENT_DAYS = 30

/** The catalog skills matching `terms` that `filter` lets through: those whose
 *  name the search finds, then Cate's own, then in its order. */
export function skillCatalog(index: readonly SkillEntry[], terms: readonly string[], filter: SkillFilter, skills: readonly WorkspaceSkill[] = [], now = Date.now()): SkillEntry[] {
  const here = new Set(skills.map((skill) => skill.id))
  const since = new Date(now - RECENT_DAYS * 86_400_000).toISOString()
  const query = terms.join(' ')
  // 0 for the name itself, 1 for a name with the words in it, 2 for the rest.
  const rank = new Map(index.map((entry) => [entry, entry.name.toLowerCase() === query ? 0 : matches(terms, entry.name) ? 1 : 2]))
  const ordered = {
    stars: (a: SkillEntry, b: SkillEntry) => (b.stars ?? 0) - (a.stars ?? 0),
    updated: (a: SkillEntry, b: SkillEntry) => (b.updatedAt ?? '').localeCompare(a.updatedAt ?? ''),
    name: () => 0,
  }[filter.order]
  return index
    .filter((entry) => matches(terms, entry.name, entry.description, entry.source.repo)
      && (!filter.repo || entry.source.repo === filter.repo)
      && (!filter.recent || (entry.updatedAt ?? '') >= since)
      && !(filter.hideAdded && here.has(entry.id)))
    .sort((a, b) => rank.get(a)! - rank.get(b)! || Number(b.firstParty ?? false) - Number(a.firstParty ?? false)
      || ordered(a, b) || a.source.repo.localeCompare(b.source.repo) || a.name.localeCompare(b.name))
}

/** Catalog skills by the repository they come from, in the order each first
 *  appears. */
export function skillsByRepo(entries: readonly SkillEntry[]): Array<{ repo: string; skills: SkillEntry[] }> {
  const groups = new Map<string, SkillEntry[]>()
  for (const entry of entries) {
    const group = groups.get(entry.source.repo)
    if (group) group.push(entry)
    else groups.set(entry.source.repo, [entry])
  }
  return [...groups].map(([repo, skills]) => ({ repo, skills }))
}

/** What installing a placed skill again takes: where it came from, else the
 *  one catalog skill of that name. Null when nobody knows. */
export function skillToReinstall(name: string, skill: WorkspaceSkill | undefined, index: readonly SkillEntry[]): SkillToInstall | null {
  if (skill?.id && skill.source) return { id: skill.id, name, description: skill.description, source: skill.source }
  const named = index.filter((entry) => slugifySkillName(entry.name) === name)
  return named.length === 1 ? named[0] : null
}

/** Where a skill's files are on GitHub. */
export function skillSourceUrl({ repo, ref, path }: SkillToInstall['source']): string {
  return `https://github.com/${repo}${path || ref ? `/tree/${[ref || 'HEAD', ...path.split('/')].filter(Boolean).map(encodeURIComponent).join('/')}` : ''}`
}
