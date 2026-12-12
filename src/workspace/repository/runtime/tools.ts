// Running git and gh on the runtime's host, for every call in this module.

import { execFile } from 'node:child_process'
import { promisify } from 'node:util'

const execFileAsync = promisify(execFile)

/** The daemon has no console on Windows: without `windowsHide` every git and
 *  gh call would flash a console window. */
export const execTool = ((file: string, args: readonly string[], options: Parameters<typeof execFileAsync>[2]) =>
  execFileAsync(file, args, { windowsHide: true, ...options })) as typeof execFileAsync

/** The env of a git or gh call. No optional locks: a background `git status`
 *  otherwise takes index.lock for a moment, and a concurrent `git add` or
 *  commit then fails on it. No prompts: there is no terminal to answer a
 *  credential prompt, so git and gh fail instead of waiting. */
export function toolEnv(base: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  return { ...base, GIT_OPTIONAL_LOCKS: '0', GIT_TERMINAL_PROMPT: '0', GH_PROMPT_DISABLED: '1' }
}
