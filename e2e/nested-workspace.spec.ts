// Workspaces never nest. Opening a folder inside a running workspace says
// which one still runs, offers to stop it (the folder then opens) or to open
// that one, and leaves no broken entry behind. Nothing covers the app: only
// the nested workspace's own content.

import { test, expect } from '@playwright/test'
import { mkdirSync, realpathSync } from 'node:fs'
import path from 'node:path'
import { closeApp, launchApp, type LaunchResult } from './fixtures/electron-app'

let app: LaunchResult | undefined
test.afterEach(async () => { await closeApp(app?.electronApp); app = undefined })

/** Adds a folder without waiting for it to open (a refused one never does). */
const addFolder = (app: LaunchResult, root: string) =>
  app.mainWindow.evaluate((root) => { void window.__cateE2E!.addWorkspace(undefined, root) }, root)

const entries = (app: LaunchResult) => app.mainWindow.evaluate(() => window.__cateE2E!.workspaceIds())

test('a folder inside the open workspace explains itself and offers the open one', async () => {
  app = await launchApp({ workspace: true, canvas: false })
  const outer = app.project!
  const outerId = app.workspaceId!
  const inner = path.join(outer, 'packages', 'app')
  mkdirSync(inner, { recursive: true })

  await addFolder(app, realpathSync(inner))
  const page = app.mainWindow
  const blocker = page.locator('[data-connection-blocker]')
  const name = path.basename(outer)
  await expect(blocker).toContainText(`This folder is inside ${name}, which is still running.`, { timeout: 30_000 })
  await expect(page.locator('[role="dialog"]')).toHaveCount(0)
  await expect(page.locator('[data-connection-status]')).toHaveAttribute('aria-label', new RegExp(`${name} is still running`))

  await blocker.getByRole('button', { name: `Open ${path.basename(outer)}` }).click()
  await expect.poll(() => page.evaluate(() => window.__cateE2E!.selectedWorkspaceId())).toBe(outerId)
  // The folder the person opened stays in the list, to open once the outer one stops.
  await expect.poll(() => entries(app!)).toContain(outerId)
  await expect.poll(async () => (await entries(app!)).length).toBe(2)
  await expect(blocker).toHaveCount(0)
})

test('a folder around the open workspace can be removed from the list again', async () => {
  app = await launchApp({ workspace: true, canvas: false })
  const around = path.dirname(app.project!)

  await addFolder(app, around)
  const page = app.mainWindow
  const blocker = page.locator('[data-connection-blocker]')
  await expect(blocker).toContainText(`This folder contains ${path.basename(app.project!)}, which is still running.`, { timeout: 30_000 })
  await blocker.getByRole('button', { name: 'Close Workspace' }).click()
  await expect.poll(() => entries(app!)).toEqual([app!.workspaceId])
})

test('stopping the running workspace opens the folder inside it', async () => {
  app = await launchApp({ workspace: true, canvas: false })
  const outer = app.project!
  const inner = path.join(outer, 'packages', 'app')
  mkdirSync(inner, { recursive: true })

  await addFolder(app, realpathSync(inner))
  const page = app.mainWindow
  const blocker = page.locator('[data-connection-blocker]')
  // Nothing runs in the outer one, so it stops without asking.
  await blocker.getByRole('button', { name: `Stop ${path.basename(outer)}` }).click({ timeout: 30_000 })
  // The inner folder opens: as a new workspace it asks about trust first.
  await expect(page.locator('[data-workspace-opening]').getByRole('button', { name: 'Trust and open' })).toBeVisible({ timeout: 30_000 })
  await expect(blocker).toHaveCount(0)
})
