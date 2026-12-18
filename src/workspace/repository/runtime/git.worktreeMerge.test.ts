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
