import { execFileSync } from 'node:child_process'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { simpleGit } from 'simple-git'
import { afterEach, beforeEach, describe, expect, test } from 'vitest'
import { testGitHost } from '../../../test/testGit'

describe('vcs.worktreeMergeTo', () => {
  let root: string
  let primaryBranch: string

  beforeEach(async () => {
    root = await fs.mkdtemp(path.join(os.tmpdir(), 'cate-vcs-merge-'))
    const git = simpleGit(root)
    await git.init()
    await git.addConfig('user.name', 'Cate Test')
    await git.addConfig('user.email', 'cate@example.test')
    await git.addConfig('core.autocrlf', 'false')
    await fs.writeFile(path.join(root, 'shared.txt'), 'base\n')
    await git.add('shared.txt')
    await git.commit('initial')
    primaryBranch = (await git.branchLocal()).current
    await git.checkoutLocalBranch('feature')
    await fs.writeFile(path.join(root, 'shared.txt'), 'feature\n')
    await git.add('shared.txt')
    await git.commit('feature change')
    await git.checkout(primaryBranch)
  })

  afterEach(async () => {
    await fs.rm(root, { recursive: true, force: true })
  })

  function vcs() {
    return testGitHost()
  }

  test('refuses to merge over uncommitted primary-worktree changes', async () => {
    await fs.writeFile(path.join(root, 'local.txt'), 'uncommitted\n')

    const result = await vcs().worktreeMergeTo({ cwd: root, from: 'feature', to: primaryBranch })

    expect(result).toEqual({
      ok: false,
      conflict: false,
      message: `Commit or stash changes in ${primaryBranch} before merging into it.`,
    })
    expect((await simpleGit(root).status()).files).toHaveLength(1)
  })

  test('a merge that fails without conflicts is not reported as one', async () => {
    const result = await vcs().worktreeMergeTo({ cwd: root, from: 'no-such-branch', to: primaryBranch })

    expect(result).toMatchObject({ ok: false, conflict: false })
  })

  test('reviews committed and uncommitted work before integration', async () => {
    const git = simpleGit(root)
    await git.checkout('feature')

    const committed = await vcs().worktreeReview({ path: root, baseBranch: primaryBranch })

    expect(committed).toMatchObject({
      branch: 'feature',
      baseBranch: primaryBranch,
      dirty: false,
      canApply: true,
      commits: [{ message: 'feature change' }],
      files: [{ status: 'M', path: 'shared.txt' }],
    })
    await fs.writeFile(path.join(root, 'uncommitted.txt'), 'not ready\n')
    const dirty = await vcs().worktreeReview({ path: root, baseBranch: primaryBranch })

    expect(dirty.canApply).toBe(false)
    expect(dirty.dirty).toBe(true)
    expect(dirty.workingFiles).toContain('uncommitted.txt')
    expect(dirty.message).toContain('Commit or discard')
  })

  test('does not offer to apply a detached worktree', async () => {
    const git = simpleGit(root)
    await git.checkout(['--detach', 'feature'])

    const review = await vcs().worktreeReview({ path: root, baseBranch: primaryBranch })

    expect(review.canApply).toBe(false)
    expect(review.branch).toBe('')
    expect(review.message).toContain('named branch')
  })

  test('merges in the checkout that has the target, leaving the main one alone', async () => {
    const git = simpleGit(root)
    const holder = path.join(root, 'holder')
    await git.checkoutLocalBranch('rootwork')
    await git.raw(['worktree', 'add', holder, primaryBranch])
    await fs.appendFile(path.join(root, '.git', 'info', 'exclude'), 'holder\n')

    expect(await vcs().worktreeMergeTo({ cwd: root, from: 'feature', to: primaryBranch })).toMatchObject({ ok: true })

    expect(await fs.readFile(path.join(holder, 'shared.txt'), 'utf8')).toBe('feature\n')
    expect((await git.branchLocal()).current).toBe('rootwork')
    expect(await fs.readFile(path.join(root, 'shared.txt'), 'utf8')).toBe('base\n')
  })

  test('switches the main checkout when the target is checked out nowhere', async () => {
    const git = simpleGit(root)
    await git.checkoutLocalBranch('rootwork')
    expect(await vcs().worktreeMergeTo({ cwd: root, from: 'feature', to: primaryBranch })).toMatchObject({ ok: true })
    expect((await git.branchLocal()).current).toBe(primaryBranch)
  })

  const posixTest = process.platform === 'win32' ? test.skip : test
  posixTest('sees a conflict git reports in another language', async () => {
    const git = simpleGit(root)
    await fs.writeFile(path.join(root, 'shared.txt'), 'primary\n')
    await git.add('shared.txt')
    await git.commit('primary change')
    const real = execFileSync('sh', ['-c', 'command -v git']).toString().trim()
    const bin = path.join(root, '.git', 'test-bin')
    await fs.mkdir(bin)
    await fs.writeFile(path.join(bin, 'git'), `#!/bin/sh
out=$("${real}" "$@"); code=$?
[ -n "$out" ] && printf '%s\\n' "$out" | sed -e 's/CONFLICT/KONFLIKT/' -e 's/Merge conflict/Merge-Konflikt/' -e 's/Automatic merge failed.*/Automatischer Merge fehlgeschlagen/'
exit $code
`)
    await fs.chmod(path.join(bin, 'git'), 0o755)
    const german = testGitHost(() => ({ ...process.env, PATH: `${bin}${path.delimiter}${process.env.PATH ?? ''}` }))

    expect(await german.worktreeMergeTo({ cwd: root, from: 'feature', to: primaryBranch })).toMatchObject({ ok: false, conflict: true })
    expect((await git.status()).files).toHaveLength(0)

    // Updating leaves the conflict for the person to resolve.
    await git.checkout('feature')
    expect(await german.worktreeUpdateFrom({ path: root, from: primaryBranch })).toMatchObject({ ok: false, conflict: true })
    expect((await git.status()).conflicted).toEqual(['shared.txt'])
  })

  test('aborts a conflicting merge and restores a clean primary worktree', async () => {
    const git = simpleGit(root)
    await fs.writeFile(path.join(root, 'shared.txt'), 'primary\n')
    await git.add('shared.txt')
    await git.commit('primary change')

    const result = await vcs().worktreeMergeTo({ cwd: root, from: 'feature', to: primaryBranch })

    expect(result).toEqual({
      ok: false,
      conflict: true,
      message: 'The branches have conflicting changes. The merge was aborted.',
    })
    expect((await git.status()).files).toHaveLength(0)
    await expect(fs.stat(path.join(root, '.git', 'MERGE_HEAD'))).rejects.toMatchObject({ code: 'ENOENT' })
    expect((await git.branchLocal()).current).toBe(primaryBranch)
  })
})
