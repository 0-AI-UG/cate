import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, expect, it } from 'vitest'
import { devDaemon } from './dev-daemon.mjs'

let home
let killed
let alive
beforeEach(() => {
  home = mkdtempSync(path.join(os.tmpdir(), 'cate-dev-daemon-'))
  mkdirSync(path.join(home, 'machine'))
  killed = []
  alive = true
})
afterEach(() => rmSync(home, { recursive: true, force: true }))

const runs = (pid, build) => writeFileSync(path.join(home, 'machine', 'runtime.json'), JSON.stringify({ pid, build }))
const begin = () => devDaemon(home, '1+mine', { isRuntime: () => alive, kill: (pid) => killed.push(pid) })

it('stops the daemon of its own build that came up during the run', () => {
  const stop = begin()
  runs(11, '1+mine')
  expect(stop()).toBe(11)
  expect(killed).toEqual([11])
})

it('leaves a daemon that ran before alone, also one of the same build', () => {
  runs(11, '1+mine')
  const stop = begin()
  expect(stop()).toBeNull()
  // Replaced during the run by one of this build.
  runs(12, '1+mine')
  expect(stop()).toBe(12)
  expect(killed).toEqual([12])
})

it('leaves a daemon of another build, a pid that is no daemon, and no daemon alone', () => {
  const stop = begin()
  expect(stop()).toBeNull()
  runs(11, '1+other')
  expect(stop()).toBeNull()
  runs(11, '1+mine')
  alive = false
  expect(stop()).toBeNull()
  expect(killed).toEqual([])
})
