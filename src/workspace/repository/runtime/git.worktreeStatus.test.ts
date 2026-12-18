import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { simpleGit } from 'simple-git'
import { afterEach, beforeEach, describe, expect, test } from 'vitest'
import { testGitHost } from '../../../test/testGit'
import { checksOf } from './git'

const posixTest = process.platform === 'win32' ? test.skip : test

async function commit(dir: string, file: string, text: string) {
  await fs.writeFile(path.join(dir, file), text)
  const git = simpleGit(dir)
  await git.add(file)
  await git.commit(`change ${file}`)
}

async function identity(dir: string) {
  const git = simpleGit(dir)
  await git.addConfig('user.name', 'Cate Test')
  await git.addConfig('user.email', 'cate@example.test')
}

describe('worktree status against upstream and base', () => {
  let tmp: string
  let origin: string
  let clone: string

  beforeEach(async () => {
    tmp = await fs.mkdtemp(path.join(os.tmpdir(), 'cate-vcs-status-'))
    origin = path.join(tmp, 'origin.git')
    const seed = path.join(tmp, 'seed')
    clone = path.join(tmp, 'clone')
    await simpleGit().raw(['init', '--bare', '-b', 'main', origin])
    await simpleGit().raw(['init', '-b', 'main', seed])
    await identity(seed)
    await commit(seed, 'a.txt', 'a\n')
    await simpleGit(seed).raw(['push', origin, 'main'])
    await simpleGit().clone(origin, clone)
    await identity(clone)
  })

  afterEach(async () => {
    await fs.rm(tmp, { recursive: true, force: true })
  })

  test('the base checkout on main is measured against its upstream', async () => {
    const status = await testGitHost().worktreeStatus({ path: clone })
    expect(status).toMatchObject({ branch: 'main', upstream: 'origin/main', ahead: 0, behind: 0, unpublished: 0, base: { ref: 'origin/main', ahead: 0, behind: 0 } })
    expect(await testGitHost().defaultBase({ cwd: clone })).toBe('origin/main')
  })

  test('a branch never pushed has no upstream and counts its commits as unpublished', async () => {
    await simpleGit(clone).checkoutLocalBranch('feature')
    await commit(clone, 'b.txt', 'b\n')
    await commit(clone, 'c.txt', 'c\n')
    const status = await testGitHost().worktreeStatus({ path: clone })
    expect(status).toMatchObject({ branch: 'feature', upstream: null, ahead: 0, unpublished: 2, base: { ref: 'origin/main', ahead: 2, behind: 0 } })
  })

  test('behind the base is counted against origin, not against the upstream', async () => {
    await simpleGit(clone).checkoutLocalBranch('feature')
    await commit(clone, 'b.txt', 'b\n')
    await simpleGit(clone).push(['-u', 'origin', 'feature'])
    // main moves on elsewhere.
    const other = path.join(tmp, 'other')
    await simpleGit().clone(origin, other)
    await identity(other)
    await commit(other, 'd.txt', 'd\n')
    await simpleGit(other).push('origin', 'main')
    await simpleGit(clone).fetch()
    const status = await testGitHost().worktreeStatus({ path: clone })
    expect(status).toMatchObject({ upstream: 'origin/feature', ahead: 0, behind: 0, unpublished: 0, base: { ref: 'origin/main', ahead: 1, behind: 1 } })
  })

  test('without a remote the base is the local main', async () => {
    const local = path.join(tmp, 'local')
    await simpleGit().raw(['init', '-b', 'main', local])
    await identity(local)
    await commit(local, 'a.txt', 'a\n')
    expect(await testGitHost().defaultBase({ cwd: local })).toBe('main')
    expect(await testGitHost().worktreeStatus({ path: local })).toMatchObject({ upstream: null, base: { ref: 'main', ahead: 0, behind: 0 } })
  })
})

describe('pull request status', () => {
  let tmp: string
  let env: () => NodeJS.ProcessEnv

  beforeEach(async () => {
    tmp = await fs.mkdtemp(path.join(os.tmpdir(), 'cate-vcs-prstatus-'))
    const bin = path.join(tmp, 'bin')
    await fs.mkdir(bin)
    await fs.writeFile(path.join(bin, 'gh'), `#!/bin/sh
if [ "$1" = "--version" ]; then echo "gh version test"; exit 0; fi
case "$3" in
  none) echo 'no pull requests found for branch "none"' >&2; exit 1 ;;
  broken) echo 'error connecting to api.github.com' >&2; exit 1 ;;
  *) echo '{"number":9,"state":"OPEN","url":"https://github.com/o/r/pull/9","isDraft":false,"statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"},{"status":"IN_PROGRESS","conclusion":""}]}' ;;
esac
`)
    await fs.chmod(path.join(bin, 'gh'), 0o755)
    env = () => ({ ...process.env, PATH: `${bin}${path.delimiter}${process.env.PATH ?? ''}` })
  })

  afterEach(async () => {
    await fs.rm(tmp, { recursive: true, force: true })
  })

  posixTest('reads the PR and its checks', async () => {
    expect(await testGitHost(env).prStatus({ path: tmp, branch: 'feature' }))
      .toEqual({ number: 9, state: 'OPEN', url: 'https://github.com/o/r/pull/9', isDraft: false, checks: 'pending' })
  })

  posixTest('tells "no PR" from "GitHub could not be asked"', async () => {
    expect(await testGitHost(env).prStatus({ path: tmp, branch: 'none' })).toBeNull()
    await expect(testGitHost(env).prStatus({ path: tmp, branch: 'broken' })).rejects.toThrow()
  })
})

test('checks: failing beats running beats passing', () => {
  expect(checksOf([])).toBeNull()
  expect(checksOf([{ status: 'COMPLETED', conclusion: 'SUCCESS' }, { status: 'COMPLETED', conclusion: 'SKIPPED' }])).toBe('pass')
  expect(checksOf([{ status: 'COMPLETED', conclusion: 'SUCCESS' }, { status: 'QUEUED' }])).toBe('pending')
  expect(checksOf([{ state: 'PENDING' }, { status: 'COMPLETED', conclusion: 'FAILURE' }])).toBe('fail')
  expect(checksOf([{ state: 'SUCCESS' }])).toBe('pass')
})
