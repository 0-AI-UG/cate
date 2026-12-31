// The real shells, started in a terminal with startup files that put another
// folder first.

import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync, existsSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import * as pty from 'node-pty'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { PATH_FIRST_ENV, shellStart } from './shellStart'

const find = (name: string) => { try { return execFileSync('/bin/sh', ['-c', `command -v ${name}`], { encoding: 'utf8' }).trim() } catch { return '' } }

let dir: string
beforeEach(() => { dir = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'cate-shell-start-'))) })
afterEach(() => { rmSync(dir, { recursive: true, force: true }) })

describe.skipIf(process.platform === 'win32')('shellStart', () => {
  /** What `line` typed into the shell writes to a file. */
  async function typed(shell: string, extra: Record<string, string>, line: string): Promise<string> {
    const env: Record<string, string> = { HOME: dir, PATH: '/first:/usr/bin:/bin', TERM: 'xterm', [PATH_FIRST_ENV]: '/first', ...extra }
    const start = await shellStart(shell, env, path.join(dir, 'shell'))
    const terminal = pty.spawn(shell, start!.args, { cwd: dir, env: { ...env, ...start!.env } })
    try {
      const file = path.join(dir, 'said')
      terminal.write(`${line} > ${file}.part; mv ${file}.part ${file}\r`)
      await vi.waitFor(() => expect(existsSync(file)).toBe(true), { timeout: 10_000, interval: 20 })
      return readFileSync(file, 'utf8').trim()
    } finally { terminal.kill('SIGKILL') }
  }

  it.skipIf(!find('zsh'))('zsh: keeps the folder first, and the person\'s files are read as ever', async () => {
    const own = path.join(dir, 'own')
    mkdirSync(own)
    writeFileSync(path.join(own, '.zshenv'), 'export FROM_ENV=1\n')
    writeFileSync(path.join(own, '.zshrc'), 'export PATH=/theirs:$PATH FROM_RC=1\n')
    expect(await typed(find('zsh'), { ZDOTDIR: own }, 'echo "$PATH $FROM_ENV$FROM_RC $ZDOTDIR"')).toBe(`/first:/theirs:/usr/bin:/bin 11 ${own}`)
  })

  it.skipIf(!find('zsh'))('zsh: without a ZDOTDIR of its own reads HOME\'s, and sets none', async () => {
    writeFileSync(path.join(dir, '.zshrc'), 'export PATH=/theirs:$PATH\n')
    expect(await typed(find('zsh'), {}, 'echo "$PATH ${ZDOTDIR-none}"')).toBe('/first:/theirs:/usr/bin:/bin none')
  })

  it.skipIf(!find('bash'))('bash: keeps the folder first', async () => {
    writeFileSync(path.join(dir, '.bashrc'), 'export PATH=/theirs:$PATH FROM_RC=1\n')
    const [paths, rc] = (await typed(find('bash'), {}, 'echo "$PATH $FROM_RC"')).split(' ')
    expect(paths.split(':').slice(0, 2)).toEqual(['/first', '/theirs'])
    expect(rc).toBe('1')
  })

  it.skipIf(!find('fish'))('fish: keeps the folder first', async () => {
    mkdirSync(path.join(dir, '.config', 'fish'), { recursive: true })
    writeFileSync(path.join(dir, '.config', 'fish', 'config.fish'), 'set -gx PATH /theirs $PATH\n')
    expect((await typed(find('fish'), {}, 'string join : $PATH')).split(':').slice(0, 2)).toEqual(['/first', '/theirs'])
  })

  it('does nothing without a folder to keep first, or a way in', async () => {
    expect(await shellStart('/bin/zsh', {}, dir)).toBeNull()
    expect(await shellStart('/bin/sh', { [PATH_FIRST_ENV]: '/first' }, dir)).toBeNull()
  })
})
