// The canvas worktree menu in the running app, on a repository with an origin:
// rows say where their work stands and open panels in it, and one field
// names a new worktree's branch or finds an existing one.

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
    await page.getByRole('button', { name: 'Worktrees' }).hover()
    const menu = page.locator('[data-worktree-menu]')
    await expect(menu).toBeVisible()
    // Nothing overflows while it slides in: a scrollbar would shift the rows.
    const overflowed = await menu.evaluate(async (element) => {
      for (const end = performance.now() + 500; performance.now() < end;) {
        if (element.scrollHeight > element.clientHeight) return true
        await new Promise(requestAnimationFrame)
      }
      return false
    })
    expect(overflowed).toBe(false)

    const row = (name: string) => menu.locator('[aria-selected][title]', { hasText: name })
    await expect(row('local-idea')).toContainText('1 uncommitted', { timeout: 20_000 })
    await expect(row('shipped')).toContainText('1 to push')
    await expect(row('trunk')).toContainText('base')
    await shot(menu, 'worktree-menu.png')
    await row('local-idea').hover()
    await expect(row('local-idea').getByRole('button', { name: 'Terminal', exact: true })).toBeVisible()
    await shot(menu, 'worktree-hover.png')

    // The digits work from the start, and after presses that are not on a row.
    await page.keyboard.press('2')
    await expect(menu.locator('[aria-selected="true"]')).toHaveCount(1)
    await page.getByRole('button', { name: 'Worktrees' }).click()
    await page.keyboard.press('2')
    await expect(menu.locator('[aria-selected="true"]')).toHaveCount(0)
    await page.keyboard.press('4')
    const field = menu.getByRole('textbox')
    const remoteOnly = menu.getByRole('option', { name: /origin\/remote-only/ })
    await expect(remoteOnly).toBeVisible()
    await shot(menu, 'worktree-new.png')
    const remotes = menu.getByRole('button', { name: /^Remote branches/ })
    await remotes.click()
    await expect(remoteOnly).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(menu.getByText('New worktree…')).toBeVisible()
    await page.keyboard.press('4')
    await expect(remoteOnly).toBeVisible()
    await remotes.click()
    await remotes.click()

    await page.keyboard.type('Try the new API')
    await expect(field).toHaveValue('Try the new API')
    await expect(menu).toContainText('New branch from origin/trunk')
    await expect(menu.getByRole('option')).toHaveText(['Try-the-new-API', /^Back/])
    await field.fill('shipped')
    await expect(menu.getByRole('option', { name: /^shipped/ })).toContainText('open here')
    await field.fill('remote')
    await expect(menu.getByRole('option').first()).toHaveText('remote')
    await shot(menu, 'worktree-typed.png')
    const height = (await menu.boundingBox())!.height
    await field.fill('remote-x')
    await expect(menu.getByRole('option')).toHaveCount(2)
    // Nothing moves as the list narrows, and leaving does not close the menu.
    expect((await menu.boundingBox())!.height).toBe(height)
    await field.fill('remote')
    await page.mouse.move(5, 5)
    await page.waitForTimeout(600)
    await expect(menu).toBeVisible()
    await remoteOnly.click()

    // The form closes once the checkout exists, and the list shows it.
    await expect(menu.getByText('New worktree…')).toBeVisible({ timeout: 30_000 })
    await expect(menu.locator('[aria-selected][title]', { hasText: 'remote-only' })).toBeVisible()
    // The branch itself is checked out, not a new branch made from it.
    const list = execFileSync('git', ['worktree', 'list', '--porcelain'], { cwd: project }).toString()
    expect(list).toContain('branch refs/heads/remote-only')
    expect(execFileSync('git', ['for-each-ref', '--format=%(upstream:short)', 'refs/heads/remote-only'], { cwd: project }).toString().trim()).toBe('origin/remote-only')
  } finally { await closeApp(app, { home }) }
})
