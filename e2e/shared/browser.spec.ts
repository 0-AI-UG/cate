// Shared workspace, browser panel: each client loads the page in its own
// webview and follows the session's navigations, and a page on the runtime
// machine's loopback reaches B through loopback routing.

import { test, expect } from '@playwright/test'
import http from 'node:http'
import type { AddressInfo } from 'node:net'
import { describeShared, doc, sessionOp, sessionOpError, seedShared, snapshot, type SharedClient } from '../fixtures/shared-workspace'
import { guestEvaluate, guestUrls } from '../fixtures/electron-app'

type Tab = { id: string; url: string; title: string }
type BrowserSnapshot = { tabs: Tab[]; activeTabId: string; canGoBack: boolean }
const br = (c: SharedClient, id: string) => snapshot<BrowserSnapshot>(c, id)
const activeTab = async (c: SharedClient, id: string) => {
  const s = await br(c, id)
  return s?.tabs.find((t) => t.id === s.activeTabId)
}

let server: http.Server
let base = ''

test.beforeAll(async () => {
  // Bound to loopback on the runtime's machine only.
  server = http.createServer((req, res) => {
    const name = (req.url ?? '/').replace(/^\//, '') || 'home'
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    res.end(`<!doctype html><html><head><title>Page ${name}</title></head><body><h1>${name}</h1><button id="go">Go</button></body></html>`)
  })
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
  base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`
})
test.afterAll(async () => { await new Promise<void>((resolve) => server.close(() => resolve())) })

describeShared('browser', (pair) => {
  let panelId: string

  test('a browser made in A loads the page in both clients', async () => {
    const { a, b } = pair()
    ;({ panelId } = await seedShared(pair(), a, 'browser', { x: 80, y: 80 }, { url: `${base}/one` }))
    for (const c of [a, b]) {
      await expect.poll(async () => (await activeTab(c, panelId))?.title, { timeout: 30_000 }).toBe('Page one')
      await expect.poll(() => guestUrls(c.app.electronApp), { timeout: 30_000 }).toContainEqual(expect.stringContaining('/one'))
    }
    await expect.poll(() => guestEvaluate(b.app.electronApp, `${base}/one`, 'document.querySelector("h1").textContent').catch(() => null), { timeout: 20_000 })
      .toBe('one')
  })

  test('navigate from B moves both clients and the record', async () => {
    const { a, b } = pair()
    await sessionOp(b, panelId, { kind: 'navigate', input: `${base}/two` })
    for (const c of [a, b]) {
      await expect.poll(async () => (await activeTab(c, panelId))?.url, { timeout: 20_000 }).toBe(`${base}/two`)
      await expect.poll(() => guestUrls(c.app.electronApp), { timeout: 20_000 }).toContainEqual(expect.stringContaining('/two'))
      await expect.poll(async () => (await doc(c))?.panels[panelId]?.fields.url).toBe(`${base}/two`)
      await expect.poll(async () => (await doc(c))?.panels[panelId]?.title, { timeout: 20_000 }).toBe('Page two')
    }
    expect(await sessionOpError(a, panelId, { kind: 'navigate', input: '' })).toBe('rejected')
  })

  test('back from A returns both clients to the previous page', async () => {
    const { a, b } = pair()
    // Clients following a navigation report their history state too.
    for (const c of [a, b]) await expect.poll(async () => (await br(c, panelId))?.canGoBack, { timeout: 20_000 }).toBe(true)
    expect(await sessionOp(a, panelId, { kind: 'history', action: 'back' })).toBe(true)
    for (const c of [a, b]) await expect.poll(async () => (await activeTab(c, panelId))?.url, { timeout: 20_000 }).toBe(`${base}/one`)
  })
})
