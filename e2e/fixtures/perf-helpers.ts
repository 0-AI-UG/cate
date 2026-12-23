// Page-side lookups some specs share. They read the new client through the
// e2e harness and the DOM: a browser panel's guest lives in the persistent
// surface host (`[data-browser-surface="<panelId>"]`) and a terminal's PTY id
// is in its session snapshot.

import { expect } from '@playwright/test'
import type { Page } from 'playwright'

type Guest = HTMLElement & { getWebContentsId(): number }

/** Installs `window.__perfE2E` in the page (idempotent). */
export async function installPerfHelpers(page: Page): Promise<void> {
  await page.evaluate(() => {
    const w = window as unknown as { __perfE2E?: unknown }
    if (w.__perfE2E) return
    const guestId = (selector: string): number | null => {
      const guest = document.querySelector(selector) as Guest | null
      try { return guest ? guest.getWebContentsId() : null } catch { return null }
    }
    w.__perfE2E = {
      browserWebContentsId: (panelId: string) => guestId(`[data-browser-surface="${panelId}"] webview`),
      async ptyId(panelId: string, workspaceId?: string) {
        const snap = await window.__cateE2E!.sessionSnapshot(panelId, workspaceId, 2000) as { ptyId?: string | null } | null
        return snap?.ptyId ?? null
      },
    }
  })
}

declare global {
  interface Window {
    __perfE2E?: {
      browserWebContentsId(panelId: string): number | null
      ptyId(panelId: string, workspaceId?: string): Promise<string | null>
    }
  }
}

/** Creates `type` on the active canvas at `origin`; returns ids. */
export async function create(page: Page, type: string, origin: { x: number; y: number }, options: Record<string, unknown> = {}): Promise<{ panelId: string; nodeId: string }> {
  const created = await page.evaluate(({ type, origin, options }) => window.__cateE2E!.createOnCanvas(type, origin, options), { type, origin, options })
  if (!created) throw new Error(`could not create ${type}`)
  return created
}

export async function waitForPty(page: Page, panelId: string, timeout = 15_000): Promise<string> {
  let id: string | null = null
  await expect.poll(async () => (id = await page.evaluate((p) => window.__perfE2E!.ptyId(p), panelId)), { timeout }).not.toBeNull()
  return id!
}

export async function waitForBrowserGuest(page: Page, panelId: string, timeout = 15_000): Promise<number> {
  let id: number | null = null
  await expect.poll(async () => (id = await page.evaluate((p) => window.__perfE2E!.browserWebContentsId(p), panelId)), { timeout }).not.toBeNull()
  return id!
}
