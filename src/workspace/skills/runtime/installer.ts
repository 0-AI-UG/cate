// Writes skills into `<root>/.cate/skills/` and lists them in the manifest
// `<root>/.cate/skills.json`, which is shared through git: it says where each
// skill came from, so another machine can install the same ones.

import path from 'node:path'
import { slugifySkillName, type SkillFile, type SkillSourceRef, type SkillToInstall } from '../contract'
import { writeSkillJson, type SkillFiles, type WithDirs } from './files'
import { prepareBundle, readSkillBundle, retireBundle, skillDir, withBundleTransaction, writeSkillBundle } from './bundle'

/** A skill a person installed. No paths: the file is shared. */
export interface ManifestSkill {
  name: string
  description: string
  id: string
  source: SkillSourceRef
}

/** A row another machine wrote is checked like any input; a row of another
 *  shape is not one of ours. */
function manifestSkill(row: unknown): ManifestSkill | null {
  const { name, description, id, source } = (row ?? {}) as Partial<Record<keyof ManifestSkill, unknown>>
  if (typeof name !== 'string' || slugifySkillName(name) !== name || typeof id !== 'string') return null
  const { repo, ref, path: dir } = (source ?? {}) as Partial<Record<keyof SkillSourceRef, unknown>>
  if (typeof repo !== 'string' || typeof ref !== 'string' || typeof dir !== 'string') return null
  return { name, description: typeof description === 'string' ? description : '', id, source: { repo, ref, path: dir } }
}

export type SkillInstaller = ReturnType<typeof createSkillInstaller>

export function createSkillInstaller(deps: { files: SkillFiles; withDirs: WithDirs; root: string }) {
  const { files, withDirs, root } = deps
  const manifestPath = path.join(root, '.cate', 'skills.json')

  async function readManifest(): Promise<ManifestSkill[]> {
    try {
      const { skills } = JSON.parse(await files.readFile(manifestPath)) as { skills?: unknown }
      const rows = Array.isArray(skills) ? skills.flatMap((row) => manifestSkill(row) ?? []) : []
      return [...new Map(rows.map((row) => [row.name, row])).values()]
    } catch {
      return []
    }
  }

  const writeManifest = (skills: ManifestSkill[]) =>
    writeSkillJson(files, manifestPath, { skills: skills.sort((a, b) => a.name.localeCompare(b.name)) })

  /** Puts a skill's files in its folder and its row in the manifest. Files a
   *  person added to the folder stay. */
  function install(skill: SkillToInstall, incoming: readonly SkillFile[]): Promise<void> {
    return withDirs([root], () => withBundleTransaction(async () => {
      const name = slugifySkillName(skill.name)
      const prepared = prepareBundle(incoming, name)
      if (!prepared.some((file) => file.relPath === 'SKILL.md')) throw new Error('Skill is missing SKILL.md')
      const manifest = await readManifest()
      const row = manifest.find((other) => other.name === name)
      const current = await readSkillBundle(files, root, name)
      if (row ? row.id !== skill.id : current) throw new Error(`Another skill named ${name} is already in this workspace`)
      const kept = current?.files.filter((file) => !prepared.some((other) => other.relPath === file.relPath)) ?? []
      await writeSkillBundle(files, root, name, [...prepared, ...kept], true)
      const { repo, ref, path: dir } = skill.source
      await writeManifest([
        ...manifest.filter((other) => other !== row),
        { name, description: skill.description, id: skill.id, source: { repo, ref, path: dir } },
      ])
    }))
  }

  function uninstall(name: string): Promise<void> {
    return withDirs([root], () => withBundleTransaction(async () => {
      const manifest = await readManifest()
      await retireBundle(files, root, skillDir(root, name))
      if (manifest.some((row) => row.name === name)) await writeManifest(manifest.filter((row) => row.name !== name))
    }))
  }

  return { readManifest, install, uninstall }
}
