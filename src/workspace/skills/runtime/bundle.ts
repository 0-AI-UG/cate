// Skill bundles on disk: read, hash, stage and publish them atomically, with
// rollback when a transaction's later step (the manifest) fails.

import { AsyncLocalStorage } from 'node:async_hooks'
import { createHash, randomUUID } from 'node:crypto'
import path from 'node:path'
import { createLogger } from '@kernel/log/contract'
import { ensureSkillName, skillPathSegments, type SkillFile } from '../contract'
import { isMissingError, type SkillFiles } from './files'

const log = createLogger('skills')

interface BundlePublication {
  rollback(): Promise<void>
  cleanup(): Promise<void>
}
const publications = new AsyncLocalStorage<BundlePublication[]>()

/** Keep publication backups until both bytes and their ownership metadata are
 *  committed. Nested helpers join the same operation. */
export async function withBundleTransaction<T>(action: () => Promise<T>): Promise<T> {
  if (publications.getStore()) return action()
  const changes: BundlePublication[] = []
  return publications.run(changes, async () => {
    let result: T
    try { result = await action() }
    catch (error) {
      const failures: unknown[] = []
      for (const change of changes.reverse()) {
        try { await change.rollback() } catch (rollbackError) { failures.push(rollbackError) }
      }
      if (failures.length) throw new AggregateError([error, ...failures], `Skill transaction failed; recovery required: ${failures.map(failure => failure instanceof Error ? failure.message : String(failure)).join('; ')}`, { cause: error })
      throw error
    }
    for (const change of changes) {
      try { await change.cleanup() } catch (error) { log.warn('committed transaction retained cleanup backup: %O', error) }
    }
    return result
  })
}

/** Removing a bundle is a publication too: hide it now, keep its bytes until
 *  the ownership update commits, restore it on failure. */
export async function retireBundle(files: SkillFiles, cwd: string, destination: string): Promise<void> {
  if (!publications.getStore()) return withBundleTransaction(() => retireBundle(files, cwd, destination))
  try { await files.stat(destination) } catch (error) { if (isMissingError(error)) return; throw error }
  const backupDir = path.join(cwd, '.cate')
  await mkdirp(files, cwd, backupDir)
  const backup = path.join(backupDir, `.skills-retired-${randomUUID()}`)
  await files.rename(destination, backup)
  publications.getStore()!.push({
    rollback: async () => {
      try { await files.rename(backup, destination) }
      catch (error) { throw new Error(`Skill rollback failed; backup retained at ${backup}`, { cause: error }) }
    },
    cleanup: () => files.remove(backup).then(() => {}),
  })
}

export interface BundleFile { relPath: string; bytes: Buffer }
export interface InstalledBundle { files: BundleFile[]; path: string; contentHash: string }

/** mkdir each level under `cwd` (the host may not create parents). */
export async function mkdirp(files: SkillFiles, cwd: string, targetDir: string): Promise<void> {
  const rel = targetDir.slice(cwd.length).replace(/^[/\\]+/, '')
  let current = cwd
  for (const part of rel.split(/[/\\]+/).filter(Boolean)) {
    current = path.join(current, part)
    await files.mkdir(current)
  }
}

export async function readDirectory(files: SkillFiles, dir: string, base = ''): Promise<BundleFile[]> {
  const nodes = await files.readDir(dir)
  const out: BundleFile[] = []
  for (const node of [...nodes].sort((a, b) => a.name.localeCompare(b.name))) {
    const child = path.join(dir, node.name)
    const relPath = base ? `${base}/${node.name}` : node.name
    if (node.isDirectory) {
      out.push(...await readDirectory(files, child, relPath))
    } else {
      skillPathSegments(relPath)
      out.push({ relPath, bytes: await files.readBinary(child) })
    }
  }
  return out
}

export function hashBundle(files: readonly BundleFile[]): string {
  const hash = createHash('sha256')
  for (const file of [...files].sort((a, b) => a.relPath.localeCompare(b.relPath))) {
    hash.update(file.relPath)
    hash.update('\0')
    hash.update(String(file.bytes.length))
    hash.update('\0')
    hash.update(file.bytes)
    hash.update('\0')
  }
  return hash.digest('hex')
}

/** A skill's folder in the workspace root or a checkout. */
export function skillDir(cwd: string, name: string): string {
  if (skillPathSegments(name).length !== 1) throw new Error(`Unsafe skill name: ${name}`)
  return path.join(cwd, '.cate', 'skills', name)
}

export async function readSkillBundle(files: SkillFiles, cwd: string, name: string): Promise<InstalledBundle | null> {
  const at = skillDir(cwd, name)
  try {
    if (!(await files.stat(at)).isDirectory) throw new Error(`Unexpected skill path type: ${at}`)
  } catch (error) {
    if (isMissingError(error)) return null
    throw error
  }
  const bundle = await readDirectory(files, at)
  return { files: bundle, path: at, contentHash: hashBundle(bundle) }
}

/** Puts a skill's files in place of what its folder holds. False when the
 *  folder is there and `replace` is not set. */
export async function writeSkillBundle(files: SkillFiles, cwd: string, name: string, bundle: readonly BundleFile[], replace: boolean): Promise<boolean> {
  if (!publications.getStore()) return withBundleTransaction(() => writeSkillBundle(files, cwd, name, bundle, replace))
  const destination = skillDir(cwd, name)
  // Reject the whole input before staging or replacing a healthy install.
  for (const file of bundle) skillPathSegments(file.relPath)
  const transactionId = randomUUID()
  const cateDir = path.join(cwd, '.cate')
  const staging = path.join(cateDir, `.skills-stage-${name}-${transactionId}`)
  const backup = path.join(cateDir, `.skills-backup-${name}-${transactionId}`)
  let backupHeld = false
  let published = false

  await mkdirp(files, cwd, path.dirname(destination))
  try {
    await mkdirp(files, cwd, staging)
    for (const file of bundle) {
      const segments = skillPathSegments(file.relPath)
      if (segments.length > 1) await mkdirp(files, cwd, path.join(staging, ...segments.slice(0, -1)))
      await files.writeBinary(path.join(staging, ...segments), file.bytes)
    }
    let exists = true
    try { await files.stat(destination) } catch (error) { if (!isMissingError(error)) throw error; exists = false }
    if (exists && !replace) return false
    if (exists) {
      await files.rename(destination, backup)
      backupHeld = true
    }
    publications.getStore()!.push({
      rollback: async () => {
        if (published) await files.remove(destination)
        if (backupHeld) {
          try { await files.rename(backup, destination) }
          catch (error) { throw new Error(`Skill rollback failed; backup retained at ${backup}`, { cause: error }) }
        }
      },
      cleanup: async () => { if (backupHeld) await files.remove(backup) },
    })
    await files.rename(staging, destination)
    published = true
    return true
  } finally {
    try { await files.remove(staging) } catch { /* already renamed */ }
  }
}

/** A skill's files as they are written: its frontmatter name is its folder. */
export function prepareBundle(files: readonly SkillFile[], name: string): BundleFile[] {
  return files.map(file => {
    skillPathSegments(file.relPath)
    if (file.text === undefined && file.base64 === undefined) throw new Error(`Skill file has no content: ${file.relPath}`)
    const text = file.relPath === 'SKILL.md' && file.text !== undefined ? ensureSkillName(file.text, name) : file.text
    return { relPath: file.relPath, bytes: text !== undefined ? Buffer.from(text, 'utf8') : Buffer.from(file.base64!, 'base64') }
  })
}

export function skillFiles(files: readonly BundleFile[]): SkillFile[] {
  return files.map(file => {
    const text = file.bytes.toString('utf8')
    return Buffer.from(text, 'utf8').equals(file.bytes) ? { relPath: file.relPath, text } : { relPath: file.relPath, base64: file.bytes.toString('base64') }
  })
}
