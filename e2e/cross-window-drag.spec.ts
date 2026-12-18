// Dock tabs between the main window and detached windows, driven through the
// UI: the tab menu's "Move Panel into New Window", tab drags past the window
// edge, and drops on another window's tab bar or stack edge.
//
// A cross-window drag runs through Electron main (main/crossWindowDrag.ts):
// the source window starts it when its pointer leaves the window, main polls
// the OS cursor (`screen.getCursorScreenPoint()`) and relays it to the other
// windows, and the window under it claims the drop on release. Playwright's
// mouse only reaches one page through CDP and never moves the OS cursor, so
// the specs drive the source page's mouse and stand in for the OS cursor by
// replacing `screen.getCursorScreenPoint` in main. Everything else (the
// relay, hit testing in the target window, the claim, the placement op) is
// the app's own path.

import { test, expect } from '@playwright/test'
import type { ElectronApplication, Page } from 'playwright'
import { closeApp, launchApp } from './fixtures/electron-app'
import { layout, whereIs, type DockTree } from './fixtures/canvas-helpers'

let app: ElectronApplication
let main: Page

test.beforeEach(async () => {
  ;({ electronApp: app, mainWindow: main } = await launchApp({ canvas: false }))
})
test.afterEach(async () => closeApp(app))

type Point = { x: number; y: number }

/** Panels in the main window's single stack, created in order. */
async function seedTabs(count: number): Promise<string[]> {
  const ids: string[] = []
  for (let i = 0; i < count; i++) {
    const id = await main.evaluate(() => window.__cateE2E!.createPanel('surface'))
    expect(id).toBeTruthy()
    ids.push(id!)
  }
  for (const id of ids) await expect(main.locator(`[data-tab-panel-id="${id}"]`)).toBeVisible()
  return ids
}

/** Pages of app windows that run the client (not the drag ghost). */
async function clientPages(): Promise<Page[]> {
  const pages: Page[] = []
  for (const page of app.windows()) {
    if (page.isClosed()) continue
    if (await page.evaluate(() => window.__cateE2E?.ready === true).catch(() => false)) pages.push(page)
  }
  return pages
}

/** Waits for the client window that shows `panelId`, other than main. */
async function windowShowing(panelId: string): Promise<Page> {
  let found: Page | null = null
  await expect.poll(async () => {
    for (const page of await clientPages()) {
      if (page === main) continue
      if (await page.locator(`[data-tab-panel-id="${panelId}"]`).isVisible().catch(() => false)) { found = page; return true }
    }
    return false
  }, { timeout: 20_000 }).toBe(true)
  return found!
}

/** Detaches through the tab's context menu, as a person does. */
async function moveIntoNewWindow(panelId: string): Promise<{ page: Page; windowId: string }> {
  await main.locator(`[data-tab-panel-id="${panelId}"]`).click({ button: 'right' })
  await main.getByRole('menuitem', { name: 'Move Panel into New Window' }).click()
  const page = await windowShowing(panelId)
  await expect.poll(async () => (await whereIs(main, panelId))?.windowId ?? 'main').not.toBe('main')
  return { page, windowId: (await whereIs(main, panelId))!.windowId! }
}

/** Stands in for the OS cursor main polls during a cross-window drag. */
async function setOsCursor(point: Point): Promise<void> {
  await app.evaluate(({ screen }, p) => {
    ;(screen as unknown as { getCursorScreenPoint: () => Point }).getCursorScreenPoint = () => p
  }, point)
}

/** A point inside an element of `page`, in screen coordinates as the relay
 *  maps them back (screen = window.screenX/Y + client). */
async function stackPoint(page: Page, stackId: string, where: 'tabBar' | 'rightEdge'): Promise<Point> {
  return page.locator(`[data-dock-stack-id="${stackId}"]`).first().evaluate((el, where) => {
    const r = el.getBoundingClientRect()
    // The tab bar is the top strip; the right edge strip splits.
    const client = where === 'tabBar' ? { x: r.left + r.width / 2, y: r.top + 12 } : { x: r.right - 8, y: r.top + r.height / 2 }
    return { x: window.screenX + client.x, y: window.screenY + client.y }
  }, where)
}

/** Drags a tab of `source` out of its window and releases it with the OS
 *  cursor at `target` (a screen point over another window). Arms inside,
 *  then crosses the edge in one discrete move and holds there (see
 *  drag-detach.spec.ts: interpolated moves across the edge get coalesced
 *  under load), so the relay reaches the target window before release. */
async function dragTabAcross(source: Page, panelId: string, target: Point, targetPage: Page | null): Promise<void> {
  const box = (await source.locator(`[data-tab-panel-id="${panelId}"]`).boundingBox())!
  const grab = { x: box.x + box.width / 2, y: box.y + box.height / 2 }
  await setOsCursor(target)
  await source.mouse.move(grab.x, grab.y)
  await source.mouse.down()
  await source.mouse.move(grab.x + 40, grab.y + 20, { steps: 8 })
  const inner = await source.evaluate(() => ({ w: window.innerWidth, h: window.innerHeight }))
  await source.mouse.move(inner.w + 150, grab.y + 20)
  // The target window draws the relayed drag once main's poll reaches it.
  if (targetPage) {
    await targetPage.waitForFunction(() => document.body.classList.contains('canvas-interacting'), null, { timeout: 5_000 })
  }
  await source.waitForTimeout(300)
  await source.mouse.up()
}

const stacksOf = (tree: DockTree | null): string[][] =>
  !tree ? [] : tree.kind === 'stack' ? [tree.panels] : tree.children.flatMap(stacksOf)

/** The window's layout as the page that draws it has it. */
async function dockOfWindow(page: Page, windowId: string): Promise<DockTree | null> {
  return (await layout(page)).windows.find((w) => w.id === windowId)?.dock ?? null
}

test('the tab menu moves a panel into a new window; dragged back onto main\'s tab bar, it joins main\'s stack and the window closes', async () => {
  const [a, b] = await seedTabs(2)
  const { page: detached, windowId } = await moveIntoNewWindow(b)
  expect(await whereIs(main, b)).toMatchObject({ kind: 'window', windowId })
  await expect(main.locator(`[data-tab-panel-id="${b}"]`)).toHaveCount(0)
  await expect(detached.locator(`[data-tab-panel-id="${b}"]`)).toBeVisible()

  const mainStack = (await whereIs(main, a))!.stackId!
  const target = await stackPoint(main, mainStack, 'tabBar')
  await dragTabAcross(detached, b, target, main)

  await expect.poll(async () => (await whereIs(main, b))?.stackId, { timeout: 10_000 }).toBe(mainStack)
  await expect(main.locator(`[data-tab-panel-id="${b}"]`)).toBeVisible()
  await expect.poll(() => detached.isClosed(), { timeout: 15_000 }).toBe(true)
  expect((await layout(main)).windows.map((w) => w.id)).toEqual(['main'])
})

test('a tab dragged from main lands on a detached window\'s tab bar, and another on its edge splits it', async () => {
  const [a, b, c] = await seedTabs(3)
  const { page: detached, windowId } = await moveIntoNewWindow(c)
  // The detached window's stacks are its own page's layout.
  await expect.poll(async () => (await whereIs(detached, c))?.stackId).toBeTruthy()
  const detachedStack = (await whereIs(detached, c))!.stackId!

  // Onto the tab bar: a tab in the detached window's stack.
  const tabBar = await stackPoint(detached, detachedStack, 'tabBar')
  await dragTabAcross(main, a, tabBar, detached)
  await expect.poll(async () => (await whereIs(detached, a))?.stackId, { timeout: 10_000 }).toBe(detachedStack)
  await expect(detached.locator(`[data-tab-panel-id="${a}"]`)).toBeVisible()
  await expect(main.locator(`[data-tab-panel-id="${a}"]`)).toHaveCount(0)
  // The source's mouseup ended its drag; let the gesture state settle.
  await main.waitForFunction(() => !document.body.classList.contains('canvas-interacting'))

  // Onto the stack's right edge: a split, the moved tab on the right.
  const edge = await stackPoint(detached, detachedStack, 'rightEdge')
  await dragTabAcross(main, b, edge, detached)
  await expect.poll(async () => (await dockOfWindow(detached, windowId))?.kind, { timeout: 10_000 }).toBe('split')
  expect(stacksOf(await dockOfWindow(detached, windowId))).toEqual([[c, a], [b]])
  expect(await clientPages()).toHaveLength(2)
})

test('a dock tab dragged past the window edge detaches into a new window', async () => {
  const [a, b] = await seedTabs(2)
  const before = (await clientPages()).length
  // No other window: nothing claims, the source opens a new one at the drop.
  const box = (await main.locator(`[data-tab-panel-id="${b}"]`).boundingBox())!
  await main.mouse.move(box.x + box.width / 2, box.y + box.height / 2)
  await main.mouse.down()
  await main.mouse.move(box.x + box.width / 2 + 60, box.y + 40, { steps: 8 })
  const inner = await main.evaluate(() => ({ w: window.innerWidth, h: window.innerHeight }))
  await main.mouse.move(inner.w + 120, box.y + 40)
  await main.waitForTimeout(300)
  await main.mouse.up()

  const detached = await windowShowing(b)
  expect(await whereIs(main, b)).toMatchObject({ kind: 'window' })
  expect((await whereIs(main, b))!.windowId).not.toBe('main')
  expect((await whereIs(main, a))!.windowId).toBe('main')
  await expect(main.locator(`[data-tab-panel-id="${b}"]`)).toHaveCount(0)
  expect(await clientPages()).toHaveLength(before + 1)
  await expect(detached.locator(`[data-tab-panel-id="${b}"]`)).toBeVisible()
})
