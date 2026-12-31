// @vitest-environment node
// Cate's launcher for Pi, run in a real shell before a stand-in for the CLI,
// and its script for Windows, run here by node.
import { spawnSync } from 'node:child_process'
import { chmodSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AGENT_HOOK_SPECS } from './hooks'

const { files } = AGENT_HOOK_SPECS.pi.code
let dir: string, launcher: string, bin: string

beforeEach(() => {
  dir = realpathSync(mkdtempSync(path.join(tmpdir(), 'cate launcher-')))
  launcher = path.join(dir, 'cate-hook-pi'); bin = path.join(dir, 'bin')
  for (const made of [launcher, bin]) mkdirSync(made)
  for (const [file, content] of Object.entries(files)) writeFileSync(path.join(launcher, file), content)
  chmodSync(path.join(launcher, 'pi'), 0o755)
})
afterEach(() => rmSync(dir, { recursive: true, force: true }))

const install = () => {
  writeFileSync(path.join(bin, 'pi'), '#!/bin/sh\nfor word in "$@"; do printf "%s\\n" "$word"; done\nexit 7\n')
  chmodSync(path.join(bin, 'pi'), 0o755)
}

describe.skipIf(process.platform === 'win32').each(['shell', 'windows'] as const)('Pi by its launcher, %s', (kind) => {
  const pi = (...args: string[]) => {
    const env = { PATH: [launcher, bin, '/usr/bin', '/bin'].join(':'), CATE_HOOK_NODE: process.execPath }
    const run = kind === 'shell' ? spawnSync('/bin/sh', ['-c', 'pi "$@"', 'sh', ...args], { env, encoding: 'utf8' })
      : spawnSync(process.execPath, [path.join(launcher, 'launch.mjs'), ...args], { env, encoding: 'utf8' })
    return { words: run.stdout.split('\n').slice(0, -1), code: run.status, err: run.stderr }
  }
  const extension = () => ['--extension', path.join(launcher, 'cate-hook.ts')]

  it('runs the real one with Cate\'s extension, keeping every word and its exit code', () => {
    install()
    expect(pi()).toMatchObject({ words: extension(), code: 7 })
    expect(pi('--continue', 'fix it, "now"', '')).toMatchObject({ words: [...extension(), '--continue', 'fix it, "now"', ''], code: 7 })
  })

  it('leaves Pi\'s own commands as they are typed', () => {
    install()
    for (const command of ['install', 'remove', 'uninstall', 'update', 'list', 'config', 'auth', 'mcp']) expect(pi(command, 'x').words).toEqual([command, 'x'])
  })

  it('says so when Pi is not installed, instead of running itself', () => {
    expect(pi('go')).toMatchObject({ words: [], code: 127, err: expect.stringContaining('pi: command not found') })
  })
})
