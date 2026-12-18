// Canvas areas and notes in the running app: New Area around the selected
// panel and New Note through the canvas actions, typed into, drawn, and
// shown on the minimap.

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
  } finally { await closeApp(app, { home }) }
})
