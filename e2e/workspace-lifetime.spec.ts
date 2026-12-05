// Closing a workspace stops it by default (architecture 7.4): it asks first
// when work would end there. A workspace set to keep running shows under
// "Running in background" once closed, and can be stopped from there.

import { test, expect, type Page } from '@playwright/test'
import { closeApp, launchApp, type LaunchResult } from './fixtures/electron-app'
import { create, installPerfHelpers, waitForPty } from './fixtures/perf-helpers'

let app: LaunchResult | undefined
test.afterEach(async () => { await closeApp(app?.electronApp); app = undefined })

const row = (page: Page, id: string) => page.locator(`[data-app-sidebar] [data-workspace-id="${id}"] [role="treeitem"]`)

async function startClosing(page: Page, id: string) {
  await row(page, id).click({ modifiers: ['ControlOrMeta'] })
  await page.keyboard.press('Delete')
}

test('closing a workspace with a running command asks before stopping it', async () => {
  app = await launchApp({ domTerminals: true })
  const page = app.mainWindow
  const id = app.workspaceId!
  await installPerfHelpers(page)
  const { panelId } = await create(page, 'terminal', { x: 30, y: 30 })
  await waitForPty(page, panelId)
  await page.evaluate((p) => window.__cateE2E!.writeTerminal(p, 'sleep 300\r'), panelId)
  // The terminal's activity scan notices the program within a moment.
  await page.waitForTimeout(2500)

  await startClosing(page, id)
  await expect(page.getByText(/^Closing stops /)).toBeVisible({ timeout: 10_000 })
  await expect(page.getByText(/Still running: sleep\./)).toBeVisible()
  await page.getByRole('button', { name: 'Cancel' }).click()
  await expect(row(page, id)).toHaveCount(1)

  await startClosing(page, id)
  await page.getByRole('button', { name: 'Stop and Close' }).click()
  await expect(row(page, id)).toHaveCount(0)
  // It stopped: nothing runs in the background (once it had a moment to).
  await expect(page.locator('[data-background-workspace]')).toHaveCount(0, { timeout: 12_000 })
})

test('a workspace that keeps running shows in the background once closed, and stops from there', async () => {
  app = await launchApp({ canvas: false })
  const page = app.mainWindow
  const id = app.workspaceId!
  await page.evaluate(() => window.__cateE2E!.call('settings', 'set', { key: 'keepRunningWhile', value: ['always'] }))

  await startClosing(page, id)
  await expect(row(page, id)).toHaveCount(0)
  const background = page.locator(`[data-background-workspace="${app.project!}"]`)
  await expect(background).toBeVisible({ timeout: 10_000 })

  await background.hover()
  await background.getByRole('button', { name: /^Stop / }).click()
  await expect(background).toHaveCount(0, { timeout: 10_000 })
})
