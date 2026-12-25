import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { afterEach, beforeEach, expect, it } from 'vitest'

const root = fileURLToPath(new URL('..', import.meta.url))
const { scripts } = JSON.parse(readFileSync(path.join(root, 'package.json'), 'utf8'))
const devScripts = Object.keys(scripts).filter((name) => name === 'dev' || name.startsWith('dev:'))

let home
beforeEach(() => {
  home = mkdtempSync(path.join(os.tmpdir(), 'cate-dev-home-'))
  // Stands in for the app: says which home it was started with.
  const bin = path.join(home, 'bin')
  mkdirSync(bin)
  writeFileSync(path.join(bin, 'electron-vite'), '#!/bin/sh\necho "home=$CATE_HOME"\n', { mode: 0o755 })
  writeFileSync(path.join(bin, 'npx'), '#!/bin/sh\nexec "$@"\n', { mode: 0o755 })
})
afterEach(() => rmSync(home, { recursive: true, force: true }))

it.skipIf(process.platform === 'win32').each(devScripts)('%s never shares a daemon with the installed app', (name) => {
  const env = { ...process.env, HOME: home, PATH: `${path.join(home, 'bin')}${path.delimiter}${process.env.PATH}`, CATE_DEV_UPDATE_PORT: '0' }
  delete env.CATE_HOME
  const output = execFileSync('/bin/sh', ['-c', scripts[name]], { cwd: root, env, encoding: 'utf8' })
  expect(output).toContain(`home=${path.join(home, '.cate-dev')}\n`)
})
