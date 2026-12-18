// The canvas worktree menu in the running app, on a repository with an origin:
// rows say where their work stands and offer their next step, and a new
// worktree can be a new branch from the base or an existing branch.

import { execFileSync } from 'node:child_process'
import path from 'node:path'
import { test, expect } from '@playwright/test'
import { closeApp, launchApp, makeHome, makeProject } from './fixtures/electron-app'

const shots = process.env.CATE_E2E_SHOTS
/** A screenshot once the menu's fades and color transitions have ended. */
async function shot(locator: import('@playwright/test').Locator, name: string) {
  if (!shots) return
  await locator.page().waitForTimeout(400)
  await locator.screenshot({ path: path.join(shots, name) })
}

test('the worktree menu shows where work stands and opens existing branches', async () => {
  const home = makeHome()
  const project = makeProject(home, { git: true })
  const git = (cwd: string, ...args: string[]) => execFileSync('git', ['-c', 'user.email=e2e@cate.test', '-c', 'user.name=e2e', ...args], { cwd, stdio: 'ignore' })
  const origin = path.join(home, 'origin.git')
  git(home, 'init', '-q', '--bare', '-b', 'trunk', origin)
  git(project, 'remote', 'add', 'origin', origin)
  git(project, 'push', '-q', '-u', 'origin', 'trunk')
  git(project, 'remote', 'set-head', 'origin', 'trunk')
  // A published branch with a commit still to push, made outside Cate.
  const shipped = path.join(project, '.cate', 'worktrees', 'shipped')
  git(project, 'worktree', 'add', '-q', '-b', 'shipped', shipped)
  git(shipped, 'commit', '-q', '--allow-empty', '-m', 'one')
  git(shipped, 'push', '-q', '-u', 'origin', 'shipped')
  git(shipped, 'commit', '-q', '--allow-empty', '-m', 'two')
  // A branch never published, with two commits and an unsaved file.
  const local = path.join(project, '.cate', 'worktrees', 'local-idea')
  git(project, 'worktree', 'add', '-q', '-b', 'local-idea', local)
  git(local, 'commit', '-q', '--allow-empty', '-m', 'a')
  git(local, 'commit', '-q', '--allow-empty', '-m', 'b')
  execFileSync('sh', ['-c', 'echo draft > notes.txt'], { cwd: local })
  // A branch only on the remote.
  git(project, 'push', '-q', 'origin', 'trunk:remote-only')

  const { electronApp: app, mainWindow: page } = await launchApp({ home, workspace: project })
  try {
    await page.locator('[data-canvas-container]').waitFor()
    await page.getByRole('button', { name: 'Worktrees' }).click()
    const menu = page.locator('[data-worktree-menu]')
    await expect(menu).toBeVisible()

    const row = (name: string) => menu.locator('[aria-selected][title]', { hasText: name })
    await expect(row('local-idea')).toContainText('1 uncommitted', { timeout: 20_000 })
    await expect(row('local-idea')).toContainText('not published · 2 commits')
    await expect(row('local-idea').getByRole('button', { name: 'Publish', exact: true })).toBeVisible()
    await expect(row('shipped')).toContainText('1 to push')
    await expect(row('shipped').getByRole('button', { name: 'Push 1', exact: true })).toBeVisible()
    // The base checkout on the base branch is neither unpublished nor behind itself.
    await expect(row('trunk')).toContainText('base')
    await expect(row('trunk')).not.toContainText('not published')
    await expect(row('trunk')).not.toContainText('behind')
    await shot(menu, 'worktree-menu.png')

    await menu.getByRole('button', { name: 'New worktree…' }).click()
    await expect(menu.getByLabel('What are you working on?')).toBeFocused()
    await menu.getByLabel('What are you working on?').fill('Try the new API')
    await expect(menu).toContainText('Creates Try-the-new-API')
    await expect(menu).toContainText('origin/trunk')
    await shot(menu, 'worktree-new.png')

    await menu.getByRole('button', { name: 'Existing', exact: true }).click()
    const remoteOnly = menu.getByRole('option', { name: /origin\/remote-only/ })
    await expect(remoteOnly).toBeVisible()
    await expect(menu.getByRole('option', { name: /^shipped/ })).toBeDisabled()
    await shot(menu, 'worktree-existing.png')
    await remoteOnly.click()

    // The form closes once the checkout exists, and the list shows it.
    await expect(menu.getByRole('button', { name: 'New worktree…' })).toBeVisible({ timeout: 30_000 })
    await expect(menu.locator('[aria-selected][title]', { hasText: 'remote-only' })).toBeVisible()
    // The branch itself is checked out, not a new branch made from it.
    const list = execFileSync('git', ['worktree', 'list', '--porcelain'], { cwd: project }).toString()
    expect(list).toContain('branch refs/heads/remote-only')
    expect(execFileSync('git', ['for-each-ref', '--format=%(upstream:short)', 'refs/heads/remote-only'], { cwd: project }).toString().trim()).toBe('origin/remote-only')
  } finally { await closeApp(app, { home }) }
})
