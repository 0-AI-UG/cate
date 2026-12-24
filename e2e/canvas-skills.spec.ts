// Skills in the running app: the toolbar's skills menu lists what the
// workspace has, adds more and uninstalls them; a row dragged onto a terminal
// lands beside it and connected, and uninstalling a skill takes its items along.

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

test('skills are managed, placed and connected from the canvas toolbar', async () => {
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

    const button = page.getByRole('button', { name: 'Notes, areas and skills', exact: true })
    /** Resting on the button, then on its Skills row, turns that into the menu. */
    const openMenu = async () => {
      await button.hover()
      await page.getByRole('menuitem', { name: 'Skills' }).hover()
      await expect(menu).toBeVisible()
    }
    const menu = page.locator('[data-skills-menu]')
    const row = (name: string) => menu.getByRole('option').filter({ has: page.getByText(name, { exact: true }) })
    const item = (name: string) => page.locator('[data-canvas-skill-id]', { hasText: name })
    const items = () => page.evaluate(() => window.__cateE2E!.canvasItems().skills.map((s) => s.names.join('+')))

    await openMenu()
    await expect(row('release-notes')).toBeVisible()
    await shot(menu, 'skills-menu.png')
    await row('release-notes').hover()
    if (shots) await page.screenshot({ path: path.join(shots, 'menu-in-app.png') })

    // Dropped on a terminal it lands beside it, with a line to it.
    const node = page.locator(`[data-node-id="${nodeId}"]`).first()
    const from = (await row('release-notes').boundingBox())!
    const onto = (await node.boundingBox())!
    await page.mouse.move(from.x + 40, from.y + 10)
    await page.mouse.down()
    await page.mouse.move(from.x - 120, from.y - 160, { steps: 6 })
    await expect(page.locator('[data-drag-overlay-ghost]')).toHaveText('release-notes')
    if (shots) { await page.waitForTimeout(500); await page.screenshot({ path: path.join(shots, 'drag-skill.png') }) }
    await page.mouse.move(onto.x + 200, onto.y + 60, { steps: 6 })
    if (shots) await page.screenshot({ path: path.join(shots, 'drag-skill-onto.png') })
    await page.mouse.up()
    await expect(page.locator('[data-drag-overlay-ghost]')).toHaveCount(0)
    await expect.poll(items).toEqual(['release-notes'])
    await expect(node.getByRole('button', { name: 'Insert reference to skill release-notes' })).toBeVisible()
    await page.mouse.move(5, 5)
    await page.keyboard.press('Escape')
    await shot(item('release-notes'), 'skill-item.png')
    await shot(node, 'skill-footer.png')

    // A new panel's button drags the same way.
    const globe = (await page.getByRole('button', { name: 'New browser' }).boundingBox())!
    await page.mouse.move(globe.x + 10, globe.y + 10)
    await page.mouse.down()
    await page.mouse.move(globe.x - 100, globe.y - 250, { steps: 6 })
    await expect(page.locator('[data-drag-overlay-ghost]')).toContainText('Browser')
    if (shots) { await page.waitForTimeout(500); await page.screenshot({ path: path.join(shots, 'drag-panel.png') }) }
    await page.keyboard.press('Escape')
    await page.mouse.up()
    await expect(page.locator('[data-drag-overlay-ghost]')).toHaveCount(0)

    await item('release-notes').click({ button: 'right' })
    await expect(page.locator('[data-context-menu] [aria-label="blue"]')).toBeVisible()
    await shot(page.locator('[data-context-menu]'), 'skill-item-menu.png')
    await page.keyboard.press('Escape')

    // The menu adds one from the catalog without placing it.
    await openMenu()
    await row('Add skill…').click()
    await expect(menu.getByRole('option', { name: /^0-AI-UG\/cate\s*\d/ })).toBeVisible({ timeout: 20_000 })
    if (shots) { await page.waitForTimeout(400); await page.screenshot({ path: path.join(shots, 'add-skill.png') }) }
    await page.keyboard.type('theme')
    await shot(menu, 'add-skill-search.png')
    await row('cate-theme').click()
    await expect(row('cate-theme')).toContainText('Added')
    expect(await items()).toEqual(['release-notes'])

    // Dragged out of the list, the pinned menu makes way for it.
    const theme = (await row('cate-theme').boundingBox())!
    await page.mouse.move(theme.x + 40, theme.y + 10)
    await page.mouse.down()
    await page.mouse.move(440, 420, { steps: 8 })
    await expect(menu).toHaveCount(0)
    await page.mouse.up()
    await expect(item('cate-theme').locator('[data-canvas-skill]')).toHaveAttribute('data-skill-state', 'installed')

    // Dragged onto another skill it joins its list; dragged out of it, it is an
    // item of its own again.
    const drag = async (what: Locator, x: number, y: number, name?: string) => {
      const box = (await what.boundingBox())!
      await page.mouse.move(box.x + 60, box.y + 14)
      await page.mouse.down()
      await page.mouse.move(x, y, { steps: 8 })
      if (shots && name) await page.screenshot({ path: path.join(shots, name) })
      await page.mouse.up()
    }
    const target = (await item('release-notes').boundingBox())!
    await drag(item('cate-theme'), target.x + 60, target.y + 14, 'merge-onto.png')
    await expect.poll(items).toEqual(['release-notes+cate-theme'])
    await expect(node.getByRole('button', { name: 'Insert reference to skill cate-theme' })).toBeVisible()
    await page.mouse.move(400, 500)
    if (shots) { await page.waitForTimeout(400); await page.screenshot({ path: path.join(shots, 'skill-list.png') }) }
    await drag(page.locator('[data-canvas-skill="cate-theme"]'), 440, 420, 'take-out.png')
    await expect.poll(items).toEqual(['release-notes', 'cate-theme'])

    // A connection goes with a click anywhere on its line.
    const onLine = await page.locator('[data-panel-connection-hit]').first().evaluate((el) => {
      const path = el as unknown as SVGPathElement
      const point = path.getPointAtLength(path.getTotalLength() * 0.25).matrixTransform(path.getScreenCTM()!)
      return { x: point.x, y: point.y }
    })
    await page.mouse.move(onLine.x + 3, onLine.y + 2)
    await expect(page.locator('[data-panel-relation-mark]').first()).toHaveCSS('opacity', '1')
    if (shots) await page.screenshot({ path: path.join(shots, 'line-x.png') })
    await page.mouse.down()
    await page.mouse.up()
    await expect(page.locator('[data-panel-connection-hit]')).toHaveCount(0)

    // The catalog's repositories are managed where it is listed.
    await openMenu()
    await row('Add skill…').click()
    const actions = menu.getByRole('button', { name: '0-AI-UG/cate actions' })
    await expect(actions).toBeAttached({ timeout: 20_000 })
    await menu.getByRole('option', { name: /^0-AI-UG\/cate\s*\d/ }).hover()
    if (shots) await shot(menu, 'skills-menu-repos.png')
    await actions.click()
    await expect(page.getByRole('menuitem', { name: 'Remove…' })).toBeVisible()
    await page.keyboard.press('Escape')
    await row('Add repository…').click()
    // The list has the focus; a paste goes to the field.
    await expect(menu.getByRole('listbox')).toBeFocused()
    if (shots) await shot(menu, 'skills-menu-add-repo-empty.png')
    await app.evaluate(({ clipboard }) => clipboard.writeText('https://github.com/0-AI-UG/cate'))
    await page.keyboard.press('ControlOrMeta+v')
    await expect(menu.getByRole('textbox', { name: 'Repository' })).toHaveValue('https://github.com/0-AI-UG/cate')
    await expect(row('Look up 0-AI-UG/cate')).toBeVisible()
    if (shots) await shot(menu, 'skills-menu-add-repo.png')
    await page.keyboard.press('Escape')
    await row('Back').click()

    // Another popup of the bar closes the pinned one.
    await openMenu()
    await row('Add skill…').click()
    await page.getByRole('button', { name: 'Worktrees', exact: true }).hover()
    await expect(page.locator('[data-worktree-menu]')).toBeVisible()
    await expect(menu).toHaveCount(0)

    // Uninstalled, it leaves the canvas too.
    await openMenu()
    await row('cate-theme').hover()
    await menu.getByRole('button', { name: 'cate-theme actions' }).click()
    await expect(page.getByRole('menuitem', { name: 'Uninstall…' })).toBeVisible()
    if (shots) { await page.waitForTimeout(400); await page.screenshot({ path: path.join(shots, 'skill-row-menu.png') }) }
    await page.getByRole('menuitem', { name: 'Uninstall…' }).click()
    await expect(page.getByRole('dialog').last()).toContainText('removes it from the canvas')
    await page.getByRole('dialog').last().getByRole('option').first().click()
    await expect(item('cate-theme')).toHaveCount(0)
    expect(await items()).toEqual(['release-notes'])
    if (shots) await page.screenshot({ path: path.join(shots, 'canvas.png') })

    // Opened from its item, a skill's file shows without the file tree.
    const editor = () => page.evaluate(() => window.__cateE2E!.panels().find((p) => p.type === 'editor')?.id ?? null)
    await item('release-notes').dblclick()
    await page.locator('[data-placement-choice]').first().click()
    await expect.poll(editor).not.toBeNull()
    const files = page.getByRole('button', { name: 'Files sidebar' })
    await expect(files).toHaveAttribute('aria-pressed', 'false')
    if (shots) { await page.waitForTimeout(800); await page.screenshot({ path: path.join(shots, 'skill-file.png') }) }
  } finally { await closeApp(app, { home }) }
})
