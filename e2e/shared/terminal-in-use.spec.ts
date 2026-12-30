// Two desktops in one workspace: who a terminal is in use by, wherever its
// panel is. On a canvas both show it at one size and neither is in the other's
// way; in a dock or a window of its own each has its own size, so the one that
// has it keeps it until it stops showing it or the other takes it.

import { test, expect } from '@playwright/test'
import type { Page } from 'playwright'
import { addCanvas } from '../fixtures/electron-app'
import { launchSharedPair, seedShared, type SharedClient, type SharedPair } from '../fixtures/shared-workspace'

test.describe.configure({ mode: 'serial' })

let pair: SharedPair
test.beforeAll(async () => {
  test.setTimeout(120_000)
  pair = await launchSharedPair('local')
  // B's window is smaller: a dock has another size there.
  await pair.b.app.electronApp.evaluate(({ BrowserWindow }) => { BrowserWindow.getAllWindows()[0]!.setSize(900, 640) })
})
test.afterAll(async () => { await pair?.close() })

const propose = (c: SharedClient, change: unknown) =>
  c.page.evaluate(({ change, ws }) => window.__cateE2E!.propose(change as never, ws).ok, { change, ws: c.workspaceId })

/** What a window shows of the panel's terminal: it, or who has it. */
const shows = (page: Page, panelId: string) => page.evaluate((id) => {
  const box = document.querySelector<HTMLElement>(`[data-terminal-render-box="${id}"]`)
  if (!box) return 'nothing'
  if (box.parentElement!.textContent?.includes('In use on')) return 'in use'
  return box.style.opacity === '1' ? 'terminal' : 'waiting'
}, panelId)

/** Both settle on it, and stay so. */
async function expectShown(a: [Page, string], b: [Page, string], panelId: string): Promise<void> {
  const now = async () => [await shows(a[0], panelId), await shows(b[0], panelId)]
  await expect.poll(now, { timeout: 15_000 }).toEqual([a[1], b[1]])
  for (let i = 0; i < 5; i++) {
    await a[0].waitForTimeout(100)
    expect(await now()).toEqual([a[1], b[1]])
  }
}

const inDock = (c: SharedClient) => c.page.evaluate(() => window.__cateE2E!.createPanel('terminal', { at: { to: 'window', windowId: 'main' } }))
const openTab = (page: Page, panelId: string) => page.locator(`[data-tab-panel-id="${panelId}"]`).click()
const useHere = (page: Page) => page.getByRole('button', { name: 'Use here' }).click()

test('on a canvas both desktops have it, at any zoom and also in a split panel', async () => {
  const { a, b } = pair
  await b.page.evaluate(() => (window.__cateE2E as unknown as { setZoom(zoom: number): void }).setZoom(0.8))
  const { panelId, nodeId } = await seedShared(pair, a, 'terminal', { x: 60, y: 60 })
  await expectShown([a.page, 'terminal'], [b.page, 'terminal'], panelId)

  // Split beside another: the panes are the same size on both.
  const second = await seedShared(pair, a, 'terminal', { x: 900, y: 60 })
  const canvasId = await a.page.evaluate(() => (window.__cateE2E as unknown as { activeCanvas(): { canvasId: string } }).activeCanvas().canvasId)
  const stackId = await a.page.evaluate(({ canvasId, nodeId, ws }) => {
    const dock = window.__cateE2E!.document(ws)!.canvases[canvasId]!.nodes[nodeId]!.dock
    return dock.id
  }, { canvasId, nodeId, ws: a.workspaceId })
  expect(await propose(a, { kind: 'placePanel', id: second.panelId, at: { to: 'split', dock: { canvasId, nodeId }, beside: stackId, side: 'right', splitId: crypto.randomUUID(), stackId: crypto.randomUUID() } })).toBe(true)
  await expectShown([a.page, 'terminal'], [b.page, 'terminal'], panelId)
  await expectShown([a.page, 'terminal'], [b.page, 'terminal'], second.panelId)
})

test('in the dock it stays with the desktop that has it, until that one shows another tab or the other takes it', async () => {
  const { a, b } = pair
  const first = (await inDock(a))!
  await expectShown([a.page, 'terminal'], [b.page, 'nothing'], first)
  await openTab(b.page, first)
  await expectShown([a.page, 'terminal'], [b.page, 'in use'], first)

  // Another tab on A: nobody looks at it there any more.
  const second = (await inDock(a))!
  await expectShown([a.page, 'terminal'], [b.page, 'nothing'], second)
  await openTab(b.page, first)
  await expect.poll(() => shows(b.page, first), { timeout: 15_000 }).toBe('terminal')
  await openTab(a.page, first)
  await expectShown([a.page, 'in use'], [b.page, 'terminal'], first)
  await useHere(a.page)
  await expectShown([a.page, 'terminal'], [b.page, 'in use'], first)
})

test('a minimized window, or a pane behind a maximized one, leaves it to the other desktop', async () => {
  const { a, b } = pair
  const panelId = (await inDock(a))!
  await openTab(b.page, panelId)
  await expectShown([a.page, 'terminal'], [b.page, 'in use'], panelId)

  // E2e windows never show, so what a minimized one reports is said by hand.
  const window_ = (state: string) => a.page.evaluate((state) => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state })
    document.dispatchEvent(new Event('visibilitychange'))
  }, state)
  await window_('hidden')
  await expect.poll(() => shows(b.page, panelId), { timeout: 15_000 }).toBe('terminal')
  await window_('visible')
  await expectShown([a.page, 'in use'], [b.page, 'terminal'], panelId)
  await useHere(a.page)
  await expectShown([a.page, 'terminal'], [b.page, 'in use'], panelId)

  const button = (name: string) => a.page.locator(`[data-dock-window="main"]`).getByRole('button', { name, exact: true }).last()
  await button('Split Right').click()
  await expect(a.page.locator('[data-dock-window="main"] [data-dock-pane]')).toHaveCount(2)
  await expectShown([a.page, 'terminal'], [b.page, 'in use'], panelId)
  await button('Maximize').click()
  await expect.poll(() => shows(b.page, panelId), { timeout: 15_000 }).toBe('terminal')
  await button('Restore').click()
  await expectShown([a.page, 'in use'], [b.page, 'terminal'], panelId)
})

test('moved from the dock to a canvas both have it, and back in the dock one of them', async () => {
  const { a, b } = pair
  const panelId = (await inDock(a))!
  await openTab(b.page, panelId)
  await expectShown([a.page, 'terminal'], [b.page, 'in use'], panelId)

  // Onto a second canvas, which both open.
  await addCanvas(a.page)
  const canvas = await a.page.evaluate(() => (window.__cateE2E as unknown as { activeCanvas(): { canvasId: string; canvasPanelId: string } }).activeCanvas())
  await openTab(b.page, canvas.canvasPanelId)
  expect(await propose(a, { kind: 'placePanel', id: panelId, at: { to: 'canvas', canvasId: canvas.canvasId, nodeId: crypto.randomUUID(), stackId: crypto.randomUUID(), rect: { origin: { x: 40, y: 40 }, size: { width: 500, height: 320 } } } })).toBe(true)
  await expectShown([a.page, 'terminal'], [b.page, 'terminal'], panelId)

  expect(await propose(a, { kind: 'placePanel', id: panelId, at: { to: 'window', windowId: 'main' } })).toBe(true)
  await openTab(a.page, panelId)
  await expectShown([a.page, 'terminal'], [b.page, 'nothing'], panelId)
  await openTab(b.page, panelId)
  await expectShown([a.page, 'terminal'], [b.page, 'in use'], panelId)
})

test('in a window of its own it is in use by the desktop that has it, and never by the window it left', async () => {
  const { a, b } = pair
  const panelId = (await inDock(a))!
  await expectShown([a.page, 'terminal'], [b.page, 'nothing'], panelId)
  const windowId = crypto.randomUUID()
  expect(await propose(a, { kind: 'placePanel', id: panelId, at: { to: 'window', windowId } })).toBe(true)
  const detached = async (c: SharedClient) => {
    await expect.poll(() => c.app.electronApp.windows().filter((page) => page !== c.page).length, { timeout: 20_000 }).toBeGreaterThan(0)
    for (const page of c.app.electronApp.windows()) {
      if (page !== c.page && await page.locator(`[data-tab-panel-id="${panelId}"]`).waitFor({ timeout: 15_000 }).then(() => true, () => false)) return page
    }
    throw new Error('no window shows the panel')
  }
  const [onA, onB] = await Promise.all([detached(a), detached(b)])
  // Same size on both screens, or one has it: never neither, never a wait.
  await expect.poll(async () => [await shows(onA, panelId), await shows(onB, panelId)], { timeout: 15_000 }).toContain('terminal')
  await onB.evaluate(() => window.resizeTo(700, 420))
  await expect.poll(async () => (await Promise.all([shows(onA, panelId), shows(onB, panelId)])).sort(), { timeout: 15_000 }).toEqual(['in use', 'terminal'])
  const other = await shows(onA, panelId) === 'in use' ? onA : onB
  await useHere(other)
  await expect.poll(() => shows(other, panelId), { timeout: 15_000 }).toBe('terminal')
  await expect.poll(() => shows(other === onA ? onB : onA, panelId), { timeout: 15_000 }).toBe('in use')

  // Back in the main window the detached ones are gone and hold nothing.
  expect(await propose(a, { kind: 'placePanel', id: panelId, at: { to: 'window', windowId: 'main' } })).toBe(true)
  await openTab(a.page, panelId)
  await expect.poll(() => shows(a.page, panelId), { timeout: 15_000 }).toBe('terminal')
})
