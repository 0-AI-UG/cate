import { readFile } from 'node:fs/promises'
import path from 'node:path'

/** The main checkout of the linked git worktree at `cwd`; null when `cwd` is
 *  not the top of one. Its `.git` file points at `.git/worktrees/<name>`,
 *  whose `commondir` locates the main checkout's `.git`. */
export async function mainCheckoutOf(cwd: string): Promise<string | null> {
  try {
    const pointer = (await readFile(path.join(cwd, '.git'), 'utf-8')).match(/^gitdir:\s*(.+?)\s*$/m)
    if (!pointer) return null
    const gitDir = path.resolve(cwd, pointer[1])
    const common = path.resolve(gitDir, (await readFile(path.join(gitDir, 'commondir'), 'utf-8')).trim())
    return path.basename(common) === '.git' ? path.dirname(common) : null
  } catch {
    return null
  }
}
