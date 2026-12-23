// Keeps Cate's copies of skills in a `.cate/skills/` folder current: the
// root's skills in every worktree checkout, so an agent finds them in its own
// directory, and Cate's own `cate-cli` in the root. What Cate wrote is
// recorded in `.cate/skills-mirror.json` beside it; a copy a person edited or
// put there is never overwritten or removed.

import path from 'node:path'
import type { Logger } from '@kernel/log/contract'
import { writeSkillJson, type SkillFiles, type WithDirs } from './files'
import { hashBundle, mkdirp, readSkillBundle, retireBundle, withBundleTransaction, writeSkillBundle, type BundleFile } from './bundle'

/** The skills a folder should hold, by name; null for one whose files are
 *  missing at their source, so a copy of it is left alone. */
export type DesiredSkills = ReadonlyMap<string, readonly BundleFile[] | null>

/** What Cate wrote into a folder: each skill's content hash by name. */
type Owned = Record<string, string>

export interface SkillMirrorDeps {
  files: SkillFiles
  withDirs: WithDirs
  log: Logger
  /** Writes `<dir>/.gitignore` when missing (workspace/files owns its
   *  content). */
  ensureCateGitignore?: (cateDir: string) => Promise<void>
}

export function createSkillMirror({ files, withDirs, log, ensureCateGitignore }: SkillMirrorDeps) {
  const ownedPath = (cwd: string) => path.join(cwd, '.cate', 'skills-mirror.json')

  async function readOwned(cwd: string): Promise<Owned> {
    try {
      const { skills } = JSON.parse(await files.readFile(ownedPath(cwd))) as { skills?: unknown }
      if (!skills || typeof skills !== 'object' || Array.isArray(skills)) return {}
      return Object.fromEntries(Object.entries(skills).filter((entry): entry is [string, string] => typeof entry[1] === 'string'))
    } catch {
      // Missing or corrupt ownership metadata grants Cate no ownership.
      return {}
    }
  }

  async function syncOne(target: string, name: string, desired: readonly BundleFile[] | null | undefined, owned: Owned): Promise<void> {
    if (desired === null) return
    const current = await readSkillBundle(files, target, name)
    const ours = current !== null && current.contentHash === owned[name]
    if (current && !ours) {
      delete owned[name]
      return
    }
    if (!desired) {
      if (current) await retireBundle(files, target, current.path)
      delete owned[name]
      return
    }
    const hash = hashBundle(desired)
    if (current?.contentHash !== hash) await writeSkillBundle(files, target, name, desired, ours)
    owned[name] = hash
  }

  /** Brings `target` to `desired`; `only` names the one skill to look at.
   *  Best effort: a failure is logged, and the next sync tries again. */
  async function sync(target: string, desired: DesiredSkills, only?: string): Promise<void> {
    try {
      await withDirs([target], () => withBundleTransaction(async () => {
        const before = await readOwned(target)
        const owned = { ...before }
        const names = only === undefined ? new Set([...Object.keys(before), ...desired.keys()]) : [only]
        for (const name of names) await syncOne(target, name, desired.get(name), owned)
        if (JSON.stringify(owned) === JSON.stringify(before)) return
        const cateDir = path.join(target, '.cate')
        await mkdirp(files, target, cateDir)
        await ensureCateGitignore?.(cateDir).catch(() => { /* best effort */ })
        await writeSkillJson(files, ownedPath(target), { skills: owned })
      }))
    } catch (error) {
      log.warn('could not copy skills into %s: %O', target, error)
    }
  }

  return { sync }
}
