import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { simpleGit } from 'simple-git'
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest'
import { testGitHost } from '../../../test/testGit'
import { checksOf } from './git'

// Every test runs many git commands, which take seconds on a slow Windows machine.
vi.setConfig({ testTimeout: 30_000, hookTimeout: 30_000 })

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
  })

  test('the base is origin\'s default branch, whatever its name', async () => {
    await simpleGit(clone).push('origin', 'main:develop')
    await simpleGit(origin).raw(['symbolic-ref', 'HEAD', 'refs/heads/develop'])
    const other = path.join(tmp, 'develop')
    await simpleGit().clone(origin, other)
    expect((await testGitHost().worktreeStatus({ path: other }))?.base?.ref).toBe('origin/develop')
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
    await testGitHost().fetch({ cwd: local })
    expect(await testGitHost().worktreeStatus({ path: local })).toMatchObject({ upstream: null, base: { ref: 'main', ahead: 0, behind: 0 } })
    // What main holds is not lost with a worktree made from it.
    const targetPath = path.join(tmp, 'wt', 'feature')
    await testGitHost().addWorktree({ cwd: local, branch: 'feature', targetPath, createBranch: true, baseRef: 'main' })
    expect(await testGitHost().worktreeStatus({ path: targetPath })).toMatchObject({ unpublished: 1, atRisk: 0 })
  })

  const create = async (branch: string, baseRef = 'origin/main') => {
    const targetPath = path.join(tmp, 'wt', branch.replace(/\//g, '-'))
    await testGitHost().addWorktree({ cwd: clone, branch, targetPath, createBranch: true, baseRef })
    return targetPath
  }
  const status = async (checkout: string, discarding?: string[]) => (await testGitHost().worktreeStatus({ path: checkout, discarding }))!
  const remoteHead = async (branch: string) => (await simpleGit(origin).raw(['rev-parse', branch])).trim()
  const head = async (checkout: string) => (await simpleGit(checkout).revparse(['HEAD'])).trim()

  test('a new worktree is unpublished until it is pushed, then tracks its own branch', async () => {
    const wt = await create('feature')
    expect(await status(wt)).toMatchObject({ upstream: null, unpublished: 0, atRisk: 0 })
    await commit(wt, 'b.txt', 'b\n')
    expect(await status(wt)).toMatchObject({ upstream: null, unpublished: 1, atRisk: 1 })
    const main = await remoteHead('main')

    await testGitHost().push({ cwd: wt })

    expect(await status(wt)).toMatchObject({ upstream: 'origin/feature', ahead: 0, unpublished: 0, atRisk: 0 })
    expect(await remoteHead('feature')).toBe(await head(wt))
    expect(await remoteHead('main')).toBe(main)
  })

  test('a branch that only tracks the base it started from is never pushed to the base', async () => {
    await simpleGit(clone).raw(['checkout', '-b', 'feature', '--track', 'origin/main'])
    await commit(clone, 'b.txt', 'b\n')
    expect(await status(clone)).toMatchObject({ upstream: null, unpublished: 1 })
    const main = await remoteHead('main')
    await testGitHost().push({ cwd: clone })
    expect(await remoteHead('main')).toBe(main)
    expect(await remoteHead('feature')).toBe(await head(clone))
  })

  test('commits made after the remote branch was deleted are at risk', async () => {
    const wt = await create('feature')
    await commit(wt, 'b.txt', 'b\n')
    await testGitHost().push({ cwd: wt })
    await simpleGit(origin).raw(['branch', '-D', 'feature'])
    await testGitHost().fetch({ cwd: clone })
    await commit(wt, 'c.txt', 'c\n')
    expect(await status(wt)).toMatchObject({ upstream: null, ahead: 0, unpublished: 2, atRisk: 2 })
  })

  test('a commit on two branches is at risk only when both are discarded', async () => {
    const one = await create('one')
    await commit(one, 'b.txt', 'b\n')
    await create('two', 'one')
    expect((await status(one)).atRisk).toBe(0)
    expect((await status(one, ['one', 'two'])).atRisk).toBe(1)
  })

  test('a PR checkout pushes to the PR\'s branch', async () => {
    const wt = await create('feature')
    await commit(wt, 'b.txt', 'b\n')
    await testGitHost().push({ cwd: wt })
    // As `gh pr checkout --branch` sets it up.
    await simpleGit(clone).raw(['branch', '--track', 'cate-pr-9', 'origin/feature'])
    const checkout = path.join(tmp, 'wt', 'pr')
    await simpleGit(clone).raw(['worktree', 'add', checkout, 'cate-pr-9'])
    await commit(checkout, 'c.txt', 'c\n')
    expect(await status(checkout)).toMatchObject({ upstream: 'origin/feature', ahead: 1 })

    await testGitHost().push({ cwd: checkout })

    expect(await remoteHead('feature')).toBe(await head(checkout))
    expect((await simpleGit(origin).branchLocal()).all).not.toContain('cate-pr-9')
    expect(await status(checkout)).toMatchObject({ ahead: 0 })
  })

  test('a fork\'s PR that takes no pushes says so', async () => {
    const git = simpleGit(clone)
    await git.checkoutLocalBranch('cate-pr-9')
    await git.addConfig('branch.cate-pr-9.remote', 'origin')
    await git.addConfig('branch.cate-pr-9.merge', 'refs/pull/9/head')
    await expect(testGitHost().push({ cwd: clone })).rejects.toThrow('fork that does not accept pushes')
  })

  test('opens a branch of any remote as a local branch that tracks it', async () => {
    const second = path.join(tmp, 'second.git')
    await simpleGit().raw(['init', '--bare', '-b', 'main', second])
    const git = simpleGit(clone)
    await git.addRemote('second', second)
    await git.raw(['push', 'second', 'main:only-second', 'main:both'])
    await git.raw(['push', 'origin', 'main:both'])
    await git.raw(['fetch', '--all'])
    const open = async (branch: string) => {
      const targetPath = path.join(tmp, 'wt', branch.replace(/\//g, '-'))
      const added = await testGitHost().addWorktree({ cwd: clone, branch, targetPath })
      const { current, detached } = await simpleGit(targetPath).status()
      return { branch: added.branch, current, detached, upstream: (await status(targetPath)).upstream }
    }
    expect(await open('second/only-second')).toEqual({ branch: 'only-second', current: 'only-second', detached: false, upstream: 'second/only-second' })
    expect(await open('origin/both')).toEqual({ branch: 'both', current: 'both', detached: false, upstream: 'origin/both' })
  })

  test('a default branch that no longer exists is not the base', async () => {
    await simpleGit(clone).raw(['symbolic-ref', 'refs/remotes/origin/HEAD', 'refs/remotes/origin/renamed'])
    expect(await status(clone)).toMatchObject({ base: { ref: 'origin/main' } })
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
  merged) echo "{\\"number\\":9,\\"state\\":\\"MERGED\\",\\"url\\":\\"u\\",\\"isDraft\\":false,\\"headRefOid\\":\\"$CATE_TEST_HEAD\\"}" ;;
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
      .toEqual({ number: 9, state: 'OPEN', url: 'https://github.com/o/r/pull/9', isDraft: false, checks: 'pending', ahead: null })
  })

  posixTest('counts the checkout\'s commits past the PR\'s head', async () => {
    const repo = path.join(tmp, 'repo')
    await simpleGit().raw(['init', '-b', 'main', repo])
    await identity(repo)
    await commit(repo, 'a.txt', 'a\n')
    const merged = (await simpleGit(repo).revparse(['HEAD'])).trim()
    const ahead = async (oid: string) => {
      const withHead = () => ({ ...env(), CATE_TEST_HEAD: oid })
      return (await testGitHost(withHead).prStatus({ path: repo, branch: 'merged' }))?.ahead
    }
    expect(await ahead(merged)).toBe(0)
    await commit(repo, 'b.txt', 'b\n')
    expect(await ahead(merged)).toBe(1)
    expect(await ahead('f'.repeat(40))).toBeNull()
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
