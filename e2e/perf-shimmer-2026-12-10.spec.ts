// Opt-in: CPU of shimmer variants that keep the look but draw fewer frames.
// Four shimmering titles (one running agent) in the real renderer, window
// focused (Playwright is fine for focused windows; see perf-audit test F for
// hidden ones).
//
//   CATE_PERF_AUDIT=1 npx playwright test e2e/perf-shimmer-2026-12-10.spec.ts --workers=1
//
// Writes output/perf-audit/H-shimmer.json.

import { test } from '@playwright/test'
import type { ElectronApplication } from 'playwright'
import { mkdirSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { closeApp, launchApp, REPO_ROOT } from './fixtures/electron-app'

const W = 15_000

async function cpu(app: ElectronApplication) {
  return app.evaluate(({ app }) => Object.fromEntries(['GPU', 'Tab', 'Browser'].map((t) => [t, app.getAppMetrics().filter((m) => m.type === t).reduce((n, m) => n + (m.cpu.cumulativeCPUUsage ?? 0), 0)])))
}

const TITLE = 'claude: fix the flaky tests'
const titles = (cls: string) => [60, 90, 120, 150].map((y) =>
  `<span class="h-shim ${cls}" style="position:fixed;left:300px;top:${y}px;z-index:99999;display:block;width:200px;font:13px system-ui">${TITLE}<span aria-hidden="true" class="h-band"><span class="h-copy">${TITLE}</span></span></span>`).join('')

// Same geometry as globals.css .cate-shimmer; variants differ in timing only.
const CSS = `
.h-shim{position:relative;--hl:white}
.h-band{position:absolute;inset:0;pointer-events:none;-webkit-mask-image:linear-gradient(90deg,transparent 15%,#000 50%,transparent 85%)}
.h-copy{display:block;overflow:hidden;white-space:nowrap;color:color-mix(in srgb,currentColor 15%,var(--hl))}
@keyframes hb{0%{transform:translateX(-80%);animation-timing-function:ease-in-out}65%,100%{transform:translateX(80%)}}
@keyframes hc{0%{transform:translateX(80%);animation-timing-function:ease-in-out}65%,100%{transform:translateX(-80%)}}
@keyframes hb1{0%{opacity:1;transform:translateX(-80%)}100%{opacity:1;transform:translateX(80%)}}
@keyframes hc1{0%{transform:translateX(80%)}100%{transform:translateX(-80%)}}
.loop .h-band{animation:hb 2s infinite}.loop .h-copy{animation:hc 2s infinite}
.loopsteps .h-band{animation:hb 2s infinite steps(30)}.loopsteps .h-copy{animation:hc 2s infinite steps(30)}
.once .h-band{opacity:0}
.go .once .h-band{animation:hb1 1.3s ease-in-out 1}.go .once .h-copy{animation:hc1 1.3s ease-in-out 1}
.oncesteps .h-band{opacity:0}
.go .oncesteps .h-band{animation:hb1 1.3s steps(20) 1}.go .oncesteps .h-copy{animation:hc1 1.3s steps(20) 1}
`

/** Restarts the one-shot sweep on all titles together every `periodMs`: one
 *  timer, no animation alive between sweeps. */
const startPeriodic = (periodMs: number) => `(() => {
  const root = document.getElementById('h-root')
  const go = () => { root.classList.remove('go'); void root.offsetWidth; root.classList.add('go') }
  go(); window.__hTimer = setInterval(go, ${periodMs})
})()`

test('H shimmer variants', async () => {
  test.skip(process.env.CATE_PERF_AUDIT !== '1', 'set CATE_PERF_AUDIT=1')
  test.setTimeout(10 * 60_000)
  const { electronApp: app, mainWindow: page } = await launchApp()
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().forEach((w) => { w.setBounds({ x: 40, y: 40, width: 1600, height: 1000 }); w.show(); w.focus() }))
  await page.waitForTimeout(4000)
  const variants: { label: string; cls: string; periodMs?: number }[] = [
    { label: 'none', cls: '' },
    { label: 'today: 2 s loop, forever', cls: 'loop' },
    { label: 'loop at 15 fps (steps)', cls: 'loopsteps' },
    { label: 'one 1.3 s sweep every 4 s', cls: 'once', periodMs: 4000 },
    { label: 'one 1.3 s sweep every 8 s', cls: 'once', periodMs: 8000 },
    { label: 'one 1.3 s sweep at 15 fps every 4 s', cls: 'oncesteps', periodMs: 4000 },
    { label: 'one 1.3 s sweep every 6 s', cls: 'once', periodMs: 6000 },
    { label: 'one 1.3 s sweep at 15 fps every 8 s', cls: 'oncesteps', periodMs: 8000 },
  ]
  if (process.env.CATE_PERF_REVERSE === '1') variants.reverse()
  const results: unknown[] = []
  try {
    for (const v of variants) {
      await page.evaluate(({ css, html }) => {
        const host = document.createElement('div')
        host.id = 'h-root'
        host.innerHTML = `<style>${css}</style>${html}`
        document.body.appendChild(host)
      }, { css: CSS, html: titles(v.cls) })
      if (v.periodMs) await page.evaluate(startPeriodic(v.periodMs))
      await page.waitForTimeout(1500)
      const a = await cpu(app); const t0 = Date.now()
      await page.waitForTimeout(W)
      const b = await cpu(app); const s = (Date.now() - t0) / 1000
      const pct = (k: string) => +(((b[k] - a[k]) / s) * 100).toFixed(2)
      const r = { label: v.label, gpu: pct('GPU'), renderer: pct('Tab'), main: pct('Browser'), total: +(pct('GPU') + pct('Tab') + pct('Browser')).toFixed(2) }
      console.log('[H]', JSON.stringify(r))
      results.push(r)
      await page.evaluate(() => { clearInterval((window as unknown as { __hTimer?: number }).__hTimer); document.getElementById('h-root')?.remove() })
      await page.waitForTimeout(1500)
    }
  } finally {
    mkdirSync(path.join(REPO_ROOT, 'output', 'perf-audit'), { recursive: true })
    writeFileSync(path.join(REPO_ROOT, 'output', 'perf-audit', `H-shimmer${process.env.CATE_PERF_REVERSE === '1' ? '-reversed' : ''}.json`), JSON.stringify(results, null, 2))
    await closeApp(app)
  }
})
