// What creating terminals and switching workspaces costs. The tests pin the
// work, which is the same on every machine: how often a terminal is built, its
// PTY resized and its size redrawn. The times are printed to compare by hand.

import { test, expect } from '@playwright/test'
import type { ElectronApplication, Page } from 'playwright'
import { closeApp, addCanvas, expectTerminalText, launchApp, makeHome, makeProject, openWorkspace } from './fixtures/electron-app'
import { create } from './fixtures/perf-helpers'

// One more than have a WebGL renderer, so both renderers are on screen.
const TERMINALS = 3
const quote = (value: string) => "'" + value.replaceAll("'", "'\"'\"'") + "'"
/** Prints without a pause, and says every size its PTY was given. */
const PRINTER = `
const sizes = [];
const size = () => process.stdout.columns + 'x' + process.stdout.rows;
process.stdout.on('resize', () => sizes.push(size()));
let n = 0;
setInterval(() => process.stdout.write('\\r' + 'PRINTER ' + (++n) + ' resizes=[' + sizes.join(',') + '] END'), 8);
`

interface Drawn {
  /** Every size it was shown at, in order: the scale and box of its grid, and
   *  the screen in it. */
  sizes: string[]
  /** How many xterms it was drawn with. */
  built: number
  /** Milliseconds until the first frame that had it. */
  firstFrame: number
}

/** Starts recording what each frame draws of every terminal. */
const record = (page: Page) => page.evaluate(() => {
  const w = window as unknown as { __drawn: Record<string, Drawn>; __stop: () => void }
  const start = performance.now()
  const drawn: Record<string, Drawn> = w.__drawn = {}
  const xterms = new Set<Element>()
  let frame = 0
  const look = () => {
    for (const box of document.querySelectorAll<HTMLElement>('[data-terminal-render-box]')) {
      const node = box.closest('[data-node-id]')?.getAttribute('data-node-id') ?? 'dock'
      const xterm = box.querySelector('.xterm')
      const screen = box.querySelector<HTMLElement>('.xterm-screen')
      if (!xterm || !screen || box.style.opacity === '0') continue
      const terminal = drawn[node] ??= { sizes: [], built: 0, firstFrame: Math.round(performance.now() - start) }
      if (!xterms.has(xterm)) {
        xterms.add(xterm)
        terminal.built++
      }
      const size = `${box.style.width} ${box.style.height} ${box.style.transform} ${screen.style.width} ${screen.style.height}`
      if (terminal.sizes.at(-1) !== size) terminal.sizes.push(size)
    }
    frame = requestAnimationFrame(look)
  }
  frame = requestAnimationFrame(look)
  w.__stop = () => cancelAnimationFrame(frame)
})

const recorded = (page: Page): Promise<Record<string, Drawn>> => page.evaluate(() => {
  const w = window as unknown as { __drawn: Record<string, Drawn>; __stop: () => void }
  w.__stop()
  return w.__drawn
})

/** Waits until `count` more frames were drawn. */
const frames = (page: Page, count: number) => page.evaluate(async (left) => {
  while (left-- > 0) await new Promise((resolve) => requestAnimationFrame(resolve))
}, count)

const select = (page: Page, id: string) => page.evaluate((ws) => window.__cateE2E!.selectWorkspace(ws), id)
const xterms = (page: Page) => page.locator('[data-terminal-render-box] .xterm')

let app: ElectronApplication
let page: Page
let home: string
let first: string
let second: string
const terminals: { panelId: string; nodeId: string }[] = []

test.describe.configure({ mode: 'serial' })
test.beforeAll(async () => {
  home = makeHome()
  const launched = await launchApp({ home, workspace: makeProject(home, { name: 'one' }) })
  ;({ electronApp: app, mainWindow: page } = launched)
  first = launched.workspaceId!
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().forEach((w) => w.webContents.setBackgroundThrottling(false)))
  second = await openWorkspace(page, makeProject(home, { name: 'two' }))
  await addCanvas(page)
  await select(page, first)
  await page.waitForSelector('[data-canvas-container]')
})
test.afterAll(async () => closeApp(app, { home }))

test('creating terminals builds each once and shows it at one size', async () => {
  await record(page)
  for (let i = 0; i < TERMINALS; i++) terminals.push(await create(page, 'terminal', { x: 20 + i * 60, y: 20 + i * 60 }))
  await expect(xterms(page)).toHaveCount(TERMINALS)
  for (const { panelId } of terminals) {
    await page.evaluate(({ id, data }) => window.__cateE2E!.writeTerminal(id, data), { id: panelId, data: `${quote(process.execPath)} -e ${quote(PRINTER)}\r` })
    await expectTerminalText(page, panelId, /PRINTER \d+ resizes=\[\] END/)
  }
  await frames(page, 30)
  const drawn = await recorded(page)
  console.log('create', JSON.stringify(drawn))
  for (const { nodeId } of terminals) {
    expect(drawn[nodeId]!.built).toBe(1)
    expect(drawn[nodeId]!.sizes).toHaveLength(1)
  }
})

for (const zoom of [1, 1.5]) {
  test(`switching workspaces at zoom ${zoom} draws every terminal at its size from the first frame`, async () => {
    await page.evaluate((z) => window.__cateE2E!.setZoom(z), zoom)
    // The zoom settled: the glyphs are rendered at its scale.
    await expect.poll(() => page.evaluate(() => [...document.querySelectorAll<HTMLElement>('[data-terminal-render-box]')]
      .map((box) => Number(box.style.getPropertyValue('--cell-scale')).toFixed(1)))).toEqual(terminals.map(() => zoom.toFixed(1)))
    // Two terminals have the WebGL renderer, whose letters are narrower: the first
    // two on the page. Created at once that can be any two, coming back always
    // the oldest.
    await select(page, second)
    await expect(xterms(page)).toHaveCount(0)
    await select(page, first)
    await expect(xterms(page)).toHaveCount(TERMINALS)
    await frames(page, 30)
    await record(page)
    await frames(page, 2)
    const before = await recorded(page)
    // Marks the xterms, to know them again.
    await page.evaluate(() => document.querySelectorAll('[data-terminal-render-box] .xterm').forEach((el) => el.setAttribute('data-built-once', '')))
    for (let round = 0; round < 5; round++) {
      await select(page, second)
      await expect(xterms(page)).toHaveCount(0)
      await record(page)
      await select(page, first)
      await expect(xterms(page)).toHaveCount(TERMINALS)
      await frames(page, 30)
      const drawn = await recorded(page)
      console.log('switch', zoom, JSON.stringify(drawn))
      for (const { nodeId } of terminals) expect(drawn[nodeId]!.sizes).toEqual(before[nodeId]!.sizes)
      // All in the same frame, not one after another.
      expect(new Set(terminals.map(({ nodeId }) => drawn[nodeId]!.firstFrame)).size).toBe(1)
    }
    await expect(page.locator('[data-terminal-render-box] .xterm[data-built-once]')).toHaveCount(TERMINALS)
    for (const { panelId } of terminals) await expectTerminalText(page, panelId, /PRINTER \d+ resizes=\[\] END/)
  })
}

const tabs: string[] = []
const openTab = async (id: string) => {
  await page.locator(`[data-tab-panel-id="${id}"]`).click()
  await frames(page, 30)
}

test('dock tabs show a terminal at one size, new or switched to', async () => {
  await select(page, second)
  await expect(xterms(page)).toHaveCount(0)
  await record(page)
  for (let i = 0; i < 2; i++) {
    tabs.push((await page.evaluate(() => window.__cateE2E!.createPanel('terminal', { at: { to: 'window', windowId: 'main' } })))!)
    await expect(page.locator('[data-terminal-render-box][style*="opacity: 1"] .xterm')).toHaveCount(1)
    await expectTerminalText(page, tabs[i]!, /\S/)
    await frames(page, 30)
  }
  for (const id of [...tabs, ...tabs]) await openTab(id)
  const drawn = await recorded(page)
  console.log('dock', JSON.stringify(drawn))
  expect(drawn.dock!.built).toBe(2)
  expect(drawn.dock!.sizes).toHaveLength(1)
})

test('restarting a terminal in the dock keeps its size', async () => {
  await record(page)
  // Often enough that a frame falls into every step of it.
  for (let i = 0; i < 10; i++) {
    await page.evaluate((id) => window.__cateE2E!.sessionOp(id, { kind: 'restart', discard: true }), tabs[1]!)
    await expectTerminalText(page, tabs[1]!, /\S/)
    await frames(page, 15)
  }
  const drawn = await recorded(page)
  console.log('restart', JSON.stringify(drawn))
  expect(drawn.dock!.sizes).toHaveLength(1)
})

test('a dock tab whose size changed while it was hidden comes back at its new one', async () => {
  const width = () => page.evaluate(() => document.querySelector('[data-terminal-render-box]')!.clientWidth)
  const before = await width()
  await app.evaluate(({ BrowserWindow }) => {
    const [win] = BrowserWindow.getAllWindows()
    const [w, h] = win!.getSize()
    win!.setSize(w! - 200, h! - 100)
  })
  await expect.poll(width).toBeLessThan(before)
  await frames(page, 30)
  await record(page)
  await frames(page, 2)
  await openTab(tabs[0]!)
  const drawn = await recorded(page)
  console.log('resized tab', JSON.stringify(drawn))
  expect(drawn.dock!.built).toBe(2)
  expect(drawn.dock!.sizes).toHaveLength(1)
})

test('a canvas terminal whose panel changed size while it was hidden comes back at its new one', async () => {
  const { nodeId } = terminals[0]!
  const resized = await page.evaluate(({ ws, nodeId }) => {
    const { canvases } = window.__cateE2E!.document(ws)!
    const canvas = Object.values(canvases).find((c) => c.nodes[nodeId])!
    const { origin, size } = canvas.nodes[nodeId]!.rect
    return window.__cateE2E!.propose({ kind: 'setNodeRects', canvasId: canvas.id, rects: [{ nodeId, rect: { origin, size: { width: size.width - 150, height: size.height - 80 } } }] }, ws).ok
  }, { ws: first, nodeId })
  expect(resized).toBe(true)
  await record(page)
  await select(page, first)
  await expect(xterms(page)).toHaveCount(TERMINALS)
  await frames(page, 30)
  const drawn = await recorded(page)
  console.log('resized node', JSON.stringify(drawn))
  for (const { nodeId } of terminals) expect(drawn[nodeId]!.sizes).toHaveLength(1)
})
