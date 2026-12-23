// Shared workspace, the client that only watches: while A browses, B's
// webview follows along without being torn down or reloaded. It is marked on
// the DOM before A starts; a remount loses the mark.

import { test, expect } from '@playwright/test'
import http from 'node:http'
import type { AddressInfo } from 'node:net'
import { guestEvaluate } from '../fixtures/electron-app'
import { describeShared, sessionOp, seedShared, type SharedClient } from '../fixtures/shared-workspace'

/** Marks the element; `kept` later says whether that same element is still shown. */
async function mark(c: SharedClient, selector: string): Promise<() => Promise<boolean>> {
  const token = crypto.randomUUID()
  await c.page.locator(selector).first().evaluate((el, token) => { (el as HTMLElement).dataset.watchMark = token }, token)
  return async () => (await c.page.locator(`[data-watch-mark="${token}"]`).count()) === 1
}

let server: http.Server
let base = ''
test.beforeAll(async () => {
  server = http.createServer((req, res) => {
    const name = (req.url ?? '/').replace(/^\//, '') || 'home'
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    res.end(`<!doctype html><title>Page ${name}</title><h1>${name}</h1>`)
  })
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
  base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`
})
test.afterAll(async () => { await new Promise<void>((resolve) => server.close(() => resolve())) })

describeShared('watching', (pair) => {

  test('B watches A browse: same webview, one load per page', async () => {
    const { a, b } = pair()
    const { panelId } = await seedShared(pair(), a, 'browser', { x: 80, y: 900 }, { url: `${base}/w0` })
    // Browser pages live in the workspace's background host, not the node.
    const webview = `[data-browser-surface="${panelId}"] webview`
    await b.page.waitForSelector(webview, { state: 'attached', timeout: 20_000 })
    await expect.poll(() => guestEvaluate(b.app.electronApp, `${base}/w0`, 'document.title').catch(() => null), { timeout: 30_000 }).toBe('Page w0')
    const kept = await mark(b, webview)

    // Every page load in B's guest, sampled while A navigates twice.
    const loads = new Set<number>()
    let sampling = true
    const sampler = (async () => {
      while (sampling) {
        const origin = await guestEvaluate(b.app.electronApp, base, 'performance.timeOrigin').catch(() => null)
        if (typeof origin === 'number') loads.add(origin)
        await b.page.waitForTimeout(50)
      }
    })()
    for (const page of ['w1', 'w2']) {
      await sessionOp(a, panelId, { kind: 'navigate', input: `${base}/${page}` })
      await expect.poll(() => guestEvaluate(b.app.electronApp, `${base}/${page}`, 'document.title').catch(() => null), { timeout: 20_000 }).toBe(`Page ${page}`)
    }
    await b.page.waitForTimeout(1_000)
    sampling = false
    await sampler
    // w0, w1, w2: one load each, no reload loop.
    expect(loads.size).toBeLessThanOrEqual(3)
    expect(await kept()).toBe(true)
  })
})
