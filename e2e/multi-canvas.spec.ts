// Switching between two canvas tabs remounts the canvas: a canvas reused with
// another panel id keeps zooming and drawing through the previous one's store.
import { test, expect } from '@playwright/test'
import { launchApp, closeApp } from './fixtures/electron-app'
import type { ElectronApplication, Page } from 'playwright'

let app: ElectronApplication
let page: Page

test.beforeEach(async () => {
  ;({ electronApp: app, mainWindow: page } = await launchApp())
  await page.evaluate(() => window.__cateE2E!.setSidebarHidden(true))
  // A second canvas tab, which its creation makes the active one.
  await page.evaluate(() => void window.__cateE2E!.createPanel('canvas'))
  await page.waitForTimeout(200)
})
test.afterEach(async () => closeApp(app))

/** The single mounted canvas: its panel id, its world div's CSS transform, and
 *  its store zoom (the harness resolves the store by the mounted DOM id). */
function mountedCanvas(p: Page) {
  return p.evaluate(() => {
    const el = document.querySelector('[data-canvas-panel-id]') as HTMLElement | null
    const world = el?.querySelector('div[style*="transform-origin"]') as HTMLElement | null
    return {
      id: el?.getAttribute('data-canvas-panel-id') ?? null,
      transform: world?.style.transform ?? null,
      zoom: window.__cateE2E!.zoom(),
    }
  })
}

/** Ids of all canvas tabs in the center tab strip, in order. */
function canvasTabIds(p: Page) {
  return p.evaluate(() =>
    Array.from(document.querySelectorAll('.dock-tab-bar [data-tab-panel-id]')).map(
      (el) => el.getAttribute('data-tab-panel-id')!,
    ),
  )
}

test('switching canvas tabs remounts: each canvas shows its OWN viewport', async () => {
  const tabs = await canvasTabIds(page)
  const last = tabs[tabs.length - 1]
  const secondToLast = tabs[tabs.length - 2]

  // Zoom the active (last) canvas to 3.
  await page.evaluate(() => window.__cateE2E!.setZoom(3))
  await page.waitForTimeout(100)
  expect((await mountedCanvas(page)).transform).toContain('scale(3)')

  // Switch to the second-to-last canvas tab.
  await page.click(`.dock-tab-bar [data-tab-panel-id="${secondToLast}"]`)
  await page.waitForTimeout(200)

  let mounted = await mountedCanvas(page)
  expect(mounted.id).toBe(secondToLast)
  // Its viewport is its own (zoom 1) — NOT the previous tab's scale(3).
  expect(mounted.zoom).toBe(1)
  expect(mounted.transform).toContain('scale(1)')

  // Zooming THIS canvas updates THIS canvas's world div.
  await page.evaluate(() => window.__cateE2E!.setZoom(2))
  await page.waitForTimeout(100)
  mounted = await mountedCanvas(page)
  expect(mounted.zoom).toBe(2)
  expect(mounted.transform).toContain('scale(2)')

  // Switch back: the last canvas still has its own zoom 3.
  await page.click(`.dock-tab-bar [data-tab-panel-id="${last}"]`)
  await page.waitForTimeout(200)
  mounted = await mountedCanvas(page)
  expect(mounted.id).toBe(last)
  expect(mounted.zoom).toBe(3)
  expect(mounted.transform).toContain('scale(3)')
})
