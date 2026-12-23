// Skills: shared types. A skill is a folder with a
// `SKILL.md` (the open Agent Skills standard: `name` and `description`
// frontmatter plus optional scripts, references and assets). Cate installs it
// once, into `<root>/.cate/skills/<name>/`. Pure.

/** Cate's own skill about the `cate` command: every agent gets it, so it is
 *  never listed, placed or installed by a person. */
export const CATE_CLI_SKILL = 'cate-cli'

/** Where a skill lives in a source repo: the directory that holds its SKILL.md
 *  (`path === ''` means the repo root). */
export interface SkillSourceRef {
  /** "owner/name". */
  repo: string
  ref: string
  path: string
}

/** One catalog entry: the curated index, a crawled workspace source or a skill
 *  bundled with the runtime. */
export interface SkillEntry {
  /** `${sourceId}/${slug}`. */
  id: string
  name: string
  description: string
  tags: string[]
  format: 'skill-md'
  source: SkillSourceRef
  stars?: number
  updatedAt?: string
  provenance: 'curated' | 'user' | 'bundled'
  sourceId: string
  /** Cate's own skills, pinned to the top of the catalog. */
  firstParty?: boolean
}

/** A workspace skill source: a repo to crawl on top of the curated index. */
export interface SkillSource {
  id: string
  /** "owner/name". */
  repo: string
  ref?: string
  path?: string
}

/** A workspace source and why its repo could not be read, if so. */
export interface SkillSourceState extends SkillSource {
  error?: string
}

/** What the workspace changed about the catalog's repositories. */
export interface SkillSources {
  /** Those it added. */
  sources: SkillSourceState[]
  /** Those of Cate's it took out (`owner/name`). */
  removed: string[]
}

/** What a repo holds, looked up before it becomes a source. */
export interface SkillRepoPreview {
  /** "owner/name". */
  repo: string
  stars?: number
  updatedAt?: string
  /** Its skills; `inCatalog` when the catalog lists one already. */
  skills: { name: string; description: string; source: SkillSourceRef; inCatalog: boolean }[]
}

/** A skill of the workspace: in `.cate/skills/`, listed in the manifest
 *  `.cate/skills.json`, or on its way there. */
export interface WorkspaceSkill {
  /** Its folder, and what a canvas item or a line names it by. */
  name: string
  /** The name its SKILL.md gives, else the folder's. */
  title: string
  description: string
  /** `missing`: listed, but its files are not there. */
  state: 'installed' | 'installing' | 'failed' | 'missing'
  /** Why it failed. */
  error?: string
  /** SKILL.md on the runtime's machine. */
  path: string
  /** Its catalog id and where it came from; absent for a folder a person put
   *  there. */
  id?: string
  source?: SkillSourceRef
}

export interface WorkspaceSkills {
  /** Skills are read and installed in a trusted workspace only. */
  trusted: boolean
  skills: WorkspaceSkill[]
}

/** What installing needs of a catalog entry, or of a skill known already. */
export type SkillToInstall = Pick<SkillEntry, 'id' | 'name' | 'description' | 'source'>

/** A skill as a prompt refers to it. */
export interface SkillReference {
  description: string
  /** SKILL.md relative to the agent's directory, absolute when it is not in
   *  there, or null when the skill's files are missing. */
  path: string | null
}

/** A file of a skill bundle, relative to the skill dir with POSIX separators. */
export interface SkillFile {
  relPath: string
  /** UTF-8 text content (text files). */
  text?: string
  /** Base64 content (binary files). */
  base64?: string
}

/** Lowercase and hyphenated, as the standard names skills
 *  (`^[a-z0-9]+(-[a-z0-9]+)*$`). Doubles as the dir name and frontmatter name. */
export function slugifySkillName(name: string): string {
  const s = name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64)
    .replace(/-+$/g, '')
  return s || 'skill'
}

/** Split a bundle-relative path, rejecting paths that can escape its root. */
export function skillPathSegments(relPath: string): string[] {
  const segments = relPath.split(/[\\/]/)
  const isAbsolute = /^[\\/]/.test(relPath) || /^[a-zA-Z]:[\\/]/.test(relPath)
  if (isAbsolute || segments.some((segment) => !segment || segment === '.' || segment === '..')) {
    throw new Error(`Unsafe skill file path: ${relPath}`)
  }
  return segments
}

/** The repo a person named: `owner/name`, its GitHub address, or the address of
 *  a folder in it. Null for anything else. */
export function parseSkillRepo(text: string): Pick<SkillSource, 'repo' | 'ref' | 'path'> | null {
  const match = /^(?:(?:https?:\/\/)?(?:www\.)?github\.com\/)?([\w-]+\/[\w.-]+?)(?:\.git)?(?:\/(?:tree|blob)\/([^/]+)(?:\/(.+?))?)?\/?$/.exec(text.trim().replace(/[?#].*$/, ''))
  if (!match) return null
  const [, repo, ref, file] = match
  const path = file?.replace(/(^|\/)SKILL\.md$/, '')
  return { repo, ...(ref ? { ref } : {}), ...(path ? { path } : {}) }
}

/** Accepts "owner/name", a GitHub URL or "github.com/owner/name". */
export function parseRepo(repo: string): { owner: string; name: string } {
  const cleaned = repo
    .trim()
    .replace(/^(https?:\/\/)?(www\.)?github\.com\//, '')
    .replace(/\.git$/, '')
    .replace(/\/+$/, '')
  const [owner, name] = cleaned.split('/')
  if (!owner || !name) throw new Error(`Invalid repo: ${repo}`)
  return { owner, name }
}
