// Canvas areas and notes in the running app: New Area around the selected
// panel and New Note through the canvas actions, typed into, drawn, moved
// and colored.

import { test, expect } from '@playwright/test'
import { launchApp, closeApp } from './fixtures/electron-app'
import { create, installPerfHelpers, waitForPty } from './fixtures/perf-helpers'

test('areas and notes are made, named and drawn on the canvas', async () => {
  const { electronApp: app, mainWindow: page, home } = await launchApp()
  try {
    await page.locator('[data-canvas-container]').waitFor()
    await installPerfHelpers(page)
    const { nodeId, panelId } = await create(page, 'terminal', { x: 200, y: 200 })
    // The terminal has focus and holds it for a while; editing an area or a
    // note must still keep the text field focused.
    await waitForPty(page, panelId)
    await expect(page.locator('.xterm-helper-textarea')).toBeFocused()

    // New Area wraps the selected panel, then its title is being edited.
    await page.evaluate((id) => window.__cateE2E!.selectNodes([id]), nodeId)
    await page.evaluate(() => window.__cateE2E!.runCanvasAction('newArea'))
    const title = page.locator('[data-canvas-item="area"] input')
    await expect(title).toBeFocused()
    await title.fill('Backend')
    await title.press('Enter')
    await expect.poll(() => page.evaluate(() => window.__cateE2E!.canvasItems().areas.map((a) => a.title))).toEqual(['Backend'])
    await expect(page.locator('[data-canvas-item="area"]', { hasText: 'Backend' })).toBeVisible()

    // New Note at the menu's point, typed into and saved with Cmd+Enter.
    await page.evaluate(() => window.__cateE2E!.runCanvasAction('newNote', { x: 1200, y: 200 }))
    const text = page.locator('[data-canvas-note-id] textarea')
    await expect(text).toBeFocused()
    await text.fill('Use the v2 API')
    await text.press('Meta+Enter')
    await expect.poll(() => page.evaluate(() => window.__cateE2E!.canvasItems().notes)).toEqual([
      expect.objectContaining({ text: 'Use the v2 API', origin: { x: 1200, y: 200 } }),
    ])
    await expect(page.locator('[data-canvas-note-id]')).toContainText('Use the v2 API')

    await page.evaluate(() => window.__cateE2E!.runCanvasAction('zoomToFit'))
    await page.waitForTimeout(600)
    // Dragging the note moves it alone: no marquee, on the way or after.
    const box = (await page.locator('[data-canvas-note-id]').boundingBox())!
    await page.mouse.move(box.x + 40, box.y + box.height / 2)
    await page.mouse.down()
    await page.mouse.move(box.x + 100, box.y + box.height / 2 + 40, { steps: 5 })
    await expect(page.locator('[data-canvas-marquee]')).toHaveCount(0)
    await page.mouse.up()
    await expect.poll(() => page.evaluate(() => window.__cateE2E!.canvasItems().notes[0].origin)).not.toEqual({ x: 1200, y: 200 })

    // The header's "⋯" offers the swatches; one colors the area.
    await page.getByRole('button', { name: 'Area menu' }).click()
    await page.locator('[data-context-menu]').getByRole('button', { name: 'blue', exact: true }).click()
    await expect(page.locator('[data-context-menu]')).toHaveCount(0)
    await expect.poll(() => page.evaluate(() => window.__cateE2E!.canvasItems().areas[0].color)).toBe('blue')
    if (process.env.CATE_E2E_SHOTS) { await page.waitForTimeout(400); await page.screenshot({ path: `${process.env.CATE_E2E_SHOTS}/area.png` }) }

    // Deleting an area that holds something asks what goes with it.
    await page.getByRole('button', { name: 'Area menu' }).click()
    await page.getByRole('menuitem', { name: 'Delete Area…' }).click()
    await expect(page.getByRole('dialog').last()).toContainText('Delete Area Only')
    if (process.env.CATE_E2E_SHOTS) { await page.waitForTimeout(400); await page.screenshot({ path: `${process.env.CATE_E2E_SHOTS}/area-delete.png` }) }
    await page.getByRole('dialog').last().getByText('Delete Area Only').click()
    await expect.poll(() => page.evaluate(() => window.__cateE2E!.canvasItems().areas)).toEqual([])
    await expect(page.locator(`[data-node-id="${nodeId}"]`).first()).toBeVisible()
  } finally { await closeApp(app, { home }) }
})
