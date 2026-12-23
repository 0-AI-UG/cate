import sharp from 'sharp'
import { createServer, type Server } from 'node:http'
import { once } from 'node:events'
import type { AddressInfo } from 'node:net'
import { expect, test } from '@playwright/test'
import { closeApp, launchApp } from './fixtures/electron-app'
import { browserInvoke, createBrowser } from './fixtures/browser-control'

test('screenshots are JPEG with the display colours for an opaque page, PNG for a transparent one', async () => {
  const { electronApp: app, mainWindow: page } = await launchApp()
  let server: Server | undefined
  try {
    server = createServer((request, response) => {
      response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      response.end(`<body style="margin:0;${request.url === '/opaque' ? 'background:#fff' : ''}"><div style="margin-left:300px;width:300px;height:200px;background:rgb(20,180,70)"></div>`)
    })
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
    const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`
    for (const [path, mimeType] of [['/opaque', 'image/jpeg'], ['/transparent', 'image/png']]) {
      const browser = await createBrowser(page, origin + path, { x: 100, y: 100 })
      await expect.poll(() => browserInvoke(page, browser, 'selectTab'), { timeout: 20_000 }).toMatchObject({ ok: true })
      const result = await browserInvoke(page, browser, 'getScreenshot') as { ok: boolean; result: { screenshot: { mimeType: string; data: string } } }
      expect(result.ok, JSON.stringify(result)).toBe(true)
      expect(result.result.screenshot.mimeType).toBe(mimeType)
      const { data, info } = await sharp(Buffer.from(result.result.screenshot.data, 'base64')).removeAlpha().toColorspace('srgb').raw().toBuffer({ resolveWithObject: true })
      const at = (100 * info.width + 450) * info.channels
      // Native capture passes through the display color profile.
      for (const [channel, expected] of [20, 180, 70].entries()) expect(Math.abs(data[at + channel] - expected)).toBeLessThanOrEqual(5)
    }
  } finally {
    await closeApp(app)
    if (server) await new Promise<void>(resolve => { server!.close(() => resolve()); server!.closeAllConnections() })
  }
})
