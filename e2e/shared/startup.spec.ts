// Shared workspace, B restarting Cate: B restores the paired workspace on its
// own.

import { test, expect } from '@playwright/test'
import { hasLan, launchSharedPair, relaunchB, type SharedPair } from '../fixtures/shared-workspace'

test.describe('startup with a paired workspace [network]', () => {
  test.describe.configure({ mode: 'serial' })
  test.skip(!hasLan, 'no LAN address on this host')
  let pair: SharedPair | undefined
  test.beforeAll(async () => {
    test.setTimeout(120_000)
    pair = await launchSharedPair('network')
  })
  test.afterAll(async () => { await pair?.close() })

  test('B restarts and is back in the paired workspace', async () => {
    const p = pair!
    await relaunchB(p)
    await expect.poll(() => p.b.page.evaluate(() => window.__cateE2E!.selectedWorkspaceId()), { timeout: 30_000 }).toBe(p.b.workspaceId)
    await expect.poll(() => p.b.page.evaluate((ws) => window.__cateE2E!.connection(ws)?.state, p.b.workspaceId), { timeout: 30_000 }).toBe('connected')
    await expect(p.b.page.locator('[data-connection-blocker]')).toHaveCount(0)
  })
})
