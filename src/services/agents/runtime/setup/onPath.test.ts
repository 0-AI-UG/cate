import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, expect, it } from 'vitest'
import { commandOnPath } from './onPath'

let dir: string
beforeEach(() => { dir = fs.mkdtempSync(path.join(os.tmpdir(), 'cate-path-')) })
afterEach(() => fs.rmSync(dir, { recursive: true, force: true }))

it.skipIf(process.platform === 'win32')('finds a program in any folder of the PATH, not a folder or a file nobody can run', () => {
  const [one, two] = ['one', 'two'].map((name) => path.join(dir, name))
  fs.mkdirSync(path.join(one, 'pi'), { recursive: true })
  fs.mkdirSync(two)
  fs.writeFileSync(path.join(one, 'codex'), '', { mode: 0o644 })
  fs.writeFileSync(path.join(two, 'claude'), '', { mode: 0o755 })
  const env = { PATH: `${one}:${two}` }
  expect(['claude', 'codex', 'pi', 'opencode'].filter((command) => commandOnPath(command, env, 'linux'))).toEqual(['claude'])
  expect(commandOnPath('claude', {}, 'linux')).toBe(false)
})

it('finds a Windows command by its extensions', () => {
  fs.writeFileSync(path.join(dir, 'claude.CMD'), '')
  expect(commandOnPath('claude', { Path: dir }, 'win32')).toBe(true)
  expect(commandOnPath('codex', { Path: dir }, 'win32')).toBe(false)
})
