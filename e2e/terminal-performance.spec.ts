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
  /** Every size it was drawn at, in order: the scale and box of its grid. */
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
      const node = box.closest('[data-node-id]')?.getAttribute('data-node-id')
      const xterm = box.querySelector('.xterm')
      if (!node || !xterm) continue
      const terminal = drawn[node] ??= { sizes: [], built: 0, firstFrame: Math.round(performance.now() - start) }
      if (!xterms.has(xterm)) {
        xterms.add(xterm)
        terminal.built++
      }
      const size = `${box.style.width} ${box.style.height} ${box.style.transform}`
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

test('creating terminals builds each once and settles on one size', async () => {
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
    // Before its PTY is there, at the PTY's first grid, and at the panel's.
    expect(drawn[nodeId]!.sizes.length).toBeLessThanOrEqual(3)
  }
})

test('switching workspaces draws every terminal at its size from the first frame', async () => {
  const sizeOf = () => page.evaluate(() => Object.fromEntries([...document.querySelectorAll<HTMLElement>('[data-terminal-render-box]')]
    .map((box) => [box.closest('[data-node-id]')!.getAttribute('data-node-id')!, `${box.style.width} ${box.style.height} ${box.style.transform}`])))
  const before = await sizeOf()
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
    console.log('switch', JSON.stringify(drawn))
    for (const { nodeId } of terminals) expect(drawn[nodeId]!.sizes).toEqual([before[nodeId]])
  }
  await expect(page.locator('[data-terminal-render-box] .xterm[data-built-once]')).toHaveCount(TERMINALS)
  for (const { panelId } of terminals) await expectTerminalText(page, panelId, /PRINTER \d+ resizes=\[\] END/)
})
