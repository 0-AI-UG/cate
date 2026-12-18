// Skills in the running app: the toolbar's skills menu lists what the
// workspace has and the catalog offers, a row dragged onto a terminal lands
// beside it and connected, and an item outlives its skill's uninstall.

import { mkdirSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { test, expect, type Locator } from '@playwright/test'
import { closeApp, launchApp, makeHome, makeProject } from './fixtures/electron-app'
import { create, installPerfHelpers, waitForPty } from './fixtures/perf-helpers'

const shots = process.env.CATE_E2E_SHOTS
/** A screenshot once fades and color transitions have ended. */
async function shot(target: Locator, name: string, wait = 400) {
  if (!shots) return
  await target.page().waitForTimeout(wait)
  await target.screenshot({ path: path.join(shots, name) })
}

test('skills are found, placed, connected and uninstalled from the canvas toolbar', async () => {
  const home = makeHome()
  const project = makeProject(home, { git: true })
  const own = path.join(project, '.cate', 'skills', 'release-notes')
  mkdirSync(own, { recursive: true })
  writeFileSync(path.join(own, 'SKILL.md'), '---\nname: release-notes\ndescription: How we write release notes.\n---\n\nShort and plain.\n')

  const { electronApp: app, mainWindow: page } = await launchApp({ home, workspace: project })
  try {
    const canvas = page.locator('[data-canvas-container]')
    await canvas.waitFor()
    await installPerfHelpers(page)
    const { nodeId, panelId } = await create(page, 'terminal', { x: 420, y: 80 })
    await waitForPty(page, panelId)

    const button = page.getByRole('button', { name: 'Skills', exact: true })
    const menu = page.locator('[data-skills-menu]')
    const row = (name: string) => menu.getByRole('option').filter({ has: page.getByText(name, { exact: true }) })
    const item = (name: string) => page.locator('[data-canvas-skill-id]', { hasText: name })
    const items = () => page.evaluate(() => window.__cateE2E!.canvasItems().skills.map((s) => s.name))

    await button.hover()
    await expect(row('release-notes')).toContainText('Local')
    await expect(row('cate-theme')).toContainText('Cate')
    await shot(menu, 'skills-menu.png')
    await row('release-notes').hover()
    await expect(row('release-notes').getByRole('button', { name: 'Place on canvas' })).toBeVisible()
    await shot(menu, 'skills-menu-hover.png')

    // Dropped on a terminal it lands beside it, with a line to it.
    const node = page.locator(`[data-node-id="${nodeId}"]`).first()
    await row('release-notes').dragTo(node, { targetPosition: { x: 200, y: 60 } })
    await expect.poll(items).toEqual(['release-notes'])
    await expect(node.getByRole('button', { name: 'Insert reference to skill release-notes' })).toBeVisible()
    await page.mouse.move(5, 5)
    await page.keyboard.press('Escape')
    await shot(item('release-notes'), 'skill-item.png')
    await shot(node, 'skill-footer.png')

    // Typing finds it, Enter installs and places it; the menu stays.
    await button.hover()
    await menu.waitFor()
    await page.keyboard.type('cate-theme')
    await expect(menu.getByRole('textbox')).toHaveValue('cate-theme')
    await shot(menu, 'skills-menu-search.png')
    await page.keyboard.press('Enter')
    await expect(item('cate-theme')).toHaveAttribute('data-skill-state', 'installed')
    await expect(menu).toBeVisible()

    // Uninstalled, the item stays and can bring the skill back.
    await row('cate-theme').click({ button: 'right' })
    await shot(page.locator('[data-context-menu]'), 'skills-row-menu.png')
    await page.getByRole('menuitem', { name: 'Uninstall…' }).click()
    await page.getByRole('dialog').getByRole('option').first().click()
    await expect(item('cate-theme')).toContainText('Not installed')
    await page.keyboard.press('Escape')
    await page.keyboard.press('Escape')
    await expect(menu).toHaveCount(0)
    await shot(item('cate-theme'), 'skill-item-missing.png')
    if (shots) await page.screenshot({ path: path.join(shots, 'canvas.png') })

    if (shots) {
      // From the network: the item is there while it installs.
      await button.hover()
      await menu.waitFor()
      await page.keyboard.type('pdf')
      await expect(menu.getByRole('option').first()).toBeVisible({ timeout: 20_000 })
      await page.keyboard.press('Enter')
      await expect.poll(items).toHaveLength(3)
      await page.screenshot({ path: path.join(shots, 'installing.png') })
      await page.keyboard.press('Escape')
      await shot(item('pdf'), 'skill-item-installing.png', 150)
      await expect(menu).toHaveCount(0)
    }
    await item('cate-theme').getByRole('button', { name: 'Install again' }).click()
    await expect(item('cate-theme')).toHaveAttribute('data-skill-state', 'installed')
  } finally { await closeApp(app, { home }) }
})
