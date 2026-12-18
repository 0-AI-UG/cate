// The skills view's model: the workspace's skills and the rest of the
// catalog, filtered by a search. Pure.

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

export interface SkillRows {
  /** The workspace's skills, by title. */
  workspace: WorkspaceSkill[]
  /** Catalog skills not in the workspace: those whose name the search finds,
   *  then Cate's own, then most stars first. */
  catalog: SkillEntry[]
}

/** The rows matching `terms`, each skill shown once. */
export function skillRows(index: readonly SkillEntry[], skills: readonly WorkspaceSkill[], terms: readonly string[]): SkillRows {
  const here = new Set(skills.map((skill) => skill.id))
  const query = terms.join(' ')
  // 0 for the name itself, 1 for a name with the words in it, 2 for the rest.
  const rank = new Map(index.map((entry) => [entry, entry.name.toLowerCase() === query ? 0 : matches(terms, entry.name) ? 1 : 2]))
  return {
    workspace: skills.filter((skill) => matches(terms, skill.title, skill.name, skill.description, skill.source?.repo)),
    catalog: index
      .filter((entry) => !here.has(entry.id) && matches(terms, entry.name, entry.description, entry.source.repo))
      .sort((a, b) => rank.get(a)! - rank.get(b)! || Number(b.firstParty ?? false) - Number(a.firstParty ?? false) || (b.stars ?? 0) - (a.stars ?? 0) || a.name.localeCompare(b.name)),
  }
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
