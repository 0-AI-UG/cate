// Opt-in experiment: can Electron WebContentsView host browser panels on a
// pannable/zoomable canvas? Compares <webview> guests, a naive view that
// follows the CSS transform with setBounds every frame, and a view that is live
// only at rest and swapped for a capturePage() placeholder in motion.
// Report: docs/performance/webcontents-view-canvas-2026-12-06.md
import { test, expect } from '@playwright/test'
import { _electron as electron, type ElectronApplication, type Page } from 'playwright'
import { execFileSync } from 'node:child_process'
import { mkdirSync, rmSync, writeFileSync, existsSync, readFileSync } from 'node:fs'
import path from 'node:path'
import sharp from 'sharp'
import { copyElectronForColdGpuCache } from './fixtures/cold-electron'

type Rect = { x: number; y: number; width: number; height: number }
const RING = 24, W = 560, H = 320
const wait = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

function summarize(values: number[]) {
  const sorted = [...values].sort((a, b) => a - b)
  const at = (q: number) => sorted.length ? sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))] : null
  return { count: sorted.length, p50: at(.5), p95: at(.95), max: sorted.at(-1) ?? null, mean: sorted.length ? sorted.reduce((a, b) => a + b, 0) / sorted.length : null }
}

// ---- composited screen captures (include native child views, unlike page.screenshot) ----
type Shot = { file: string; data: Buffer; width: number; height: number; channels: number; scale: number }
async function screen(app: ElectronApplication, dir: string, name: string): Promise<Shot> {
  const bounds = await app.evaluate(() => (globalThis as any).__wcv.snapshot().contentBounds)
  const file = path.join(dir, `${name}.png`)
  execFileSync('screencapture', ['-x', '-R', `${bounds.x},${bounds.y},${bounds.width},${bounds.height}`, file])
  const { data, info } = await sharp(file).raw().toBuffer({ resolveWithObject: true })
  return { file, data, width: info.width, height: info.height, channels: info.channels, scale: info.width / bounds.width }
}
const px = (s: Shot, x: number, y: number) => { const o = (y * s.width + x) * s.channels; return [s.data[o], s.data[o + 1], s.data[o + 2]] }
const isMagenta = ([r, g, b]: number[]) => r > 190 && g < 90 && b > 190
const isBlue = ([r, g, b]: number[]) => b > 180 && r < 70 && g < 90
const isGreen = ([r, g, b]: number[]) => g > 150 && r < 110 && b > 80 && b < 200
const isOrange = ([r, g, b]: number[]) => r > 200 && g > 90 && g < 190 && b < 90

function bbox(s: Shot, test: (p: number[]) => boolean, region: Rect) {
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity, n = 0
  for (let y = Math.max(0, region.y); y < Math.min(s.height, region.y + region.height); y++) {
    for (let x = Math.max(0, region.x); x < Math.min(s.width, region.x + region.width); x++) {
      if (test(px(s, x, y))) { n++; if (x < x0) x0 = x; if (y < y0) y0 = y; if (x > x1) x1 = x; if (y > y1) y1 = y }
    }
  }
  return n ? { x: x0, y: y0, width: x1 - x0 + 1, height: y1 - y0 + 1, n } : null
}

/** DOM content rect from the magenta ring's outer box vs the page rect from its blue border, in CSS px. */
function alignment(s: Shot, regionCss?: Rect) {
  const region = regionCss ? { x: Math.floor(regionCss.x * s.scale), y: Math.floor(regionCss.y * s.scale), width: Math.ceil(regionCss.width * s.scale), height: Math.ceil(regionCss.height * s.scale) }
    : { x: 0, y: 0, width: s.width, height: s.height }
  const ring = bbox(s, isMagenta, region), page = bbox(s, isBlue, region)
  if (!ring || !page) return { ok: false, ring, page }
  const zoom = ring.width / ((W + 2 * RING) * s.scale)
  const t = RING * zoom * s.scale
  const dom = { x: ring.x + t, y: ring.y + t, width: ring.width - 2 * t, height: ring.height - 2 * t }
  const edges = { left: page.x - dom.x, top: page.y - dom.y, right: (page.x + page.width) - (dom.x + dom.width), bottom: (page.y + page.height) - (dom.y + dom.height) }
  const errCss = Math.max(...Object.values(edges).map(Math.abs)) / s.scale
  // green fraction over the inner 80% of the DOM rect: are page pixels (live, guest or placeholder) there?
  let green = 0, total = 0
  for (let gy = 1; gy <= 9; gy++) for (let gx = 1; gx <= 9; gx++) {
    total++; if (isGreen(px(s, Math.round(dom.x + dom.width * gx / 10), Math.round(dom.y + dom.height * gy / 10)))) green++
  }
  return { ok: true, zoom, errCss, edgesCss: Object.fromEntries(Object.entries(edges).map(([k, v]) => [k, v / s.scale])), greenFraction: green / total, ringOccluded: Math.abs(ring.height - (H + 2 * RING) * zoom * s.scale) > 3 * s.scale }
}

function resourceSummary(samples: any[]) {
  if (!samples.length) return null
  return { samples: samples.length, peakTotalMiB: Math.max(...samples.map(s => s.totalMiB)), meanTotalMiB: samples.reduce((a, s) => a + s.totalMiB, 0) / samples.length,
    peakGpuMiB: Math.max(...samples.map(s => s.gpuMiB)), meanCpuPercent: samples.reduce((a, s) => a + s.cpuPercent, 0) / samples.length,
    meanGpuCpuPercent: samples.reduce((a, s) => a + s.gpuCpuPercent, 0) / samples.length, maxProcesses: Math.max(...samples.map(s => s.processCount)),
    allFocused: samples.every(s => s.focused), lastByType: samples.at(-1).byType }
}

function gpuDevice() {
  try {
    const line = execFileSync('ioreg', ['-r', '-c', 'AGXAccelerator', '-l'], { encoding: 'utf8' }).split('\n').find(l => l.includes('"PerformanceStatistics"')) ?? ''
    return Number(/"Device Utilization %"=(\d+)/.exec(line)?.[1] ?? NaN)
  } catch { return NaN }
}

test('WebContentsView on a transformed canvas: webview vs follow vs swap', async () => {
  test.skip(process.env.CATE_WCV_PROFILE !== '1' || process.platform !== 'darwin', 'Opt-in foreground experiment (macOS)')
  const root = path.resolve(__dirname, '..'), entry = path.join(root, 'e2e/fixtures/webcontents-view/main.cjs')
  const output = process.env.CATE_WCV_OUTPUT ?? test.info().outputPath('webcontents-view.json')
  const images = output.replace(/\.json$/, '-images'); mkdirSync(images, { recursive: true })
  const doc: any = existsSync(output) && process.env.CATE_WCV_RESUME === '1' ? JSON.parse(readFileSync(output, 'utf8')) : { protocol: 'wcv-canvas-v1', rows: [], launches: [] }
  const save = () => writeFileSync(output, JSON.stringify(doc, null, 2))
  const modes = (process.env.CATE_WCV_MODES ?? 'webview,follow,swap').split(',').filter(Boolean)
  const github = (process.env.CATE_WCV_GITHUB ?? 'webview:pan,webview:zoom,follow:pan,swap:pan,swap:zoom').split(',').filter(Boolean)
  const reps = Number(process.env.CATE_WCV_REPS ?? 2)

  async function launch(mode: string, label: string, body: (app: ElectronApplication, page: Page, launchRow: any) => Promise<void>) {
    const copy = copyElectronForColdGpuCache(require('electron') as unknown as string)
    const app = await electron.launch({ executablePath: copy.executablePath, args: [entry], cwd: root,
      env: { ...process.env, WCV_MODE: mode, WCV_DATA: path.join(copy.root, 'profile') } })
    const launchRow: any = { mode, label, at: new Date().toISOString() }
    doc.launches.push(launchRow)
    let pids: number[] = []
    try {
      await expect.poll(() => app.windows().some(p => p.url().includes('/webcontents-view/host.html')), { timeout: 15000 }).toBe(true)
      const page = app.windows().find(p => p.url().includes('/webcontents-view/host.html'))!
      await page.waitForFunction(() => !!(window as any).__bed)
      const cdp = await page.context().newCDPSession(page)
      await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: false }) // report real focus
      launchRow.versions = await app.evaluate(() => ({ electron: process.versions.electron, chrome: process.versions.chrome }))
      launchRow.display = await app.evaluate(({ screen }) => { const d = screen.getPrimaryDisplay(); return { size: d.size, workArea: d.workArea, scale: d.scaleFactor, hz: d.displayFrequency } })
      launchRow.focusedAtStart = await app.evaluate(() => (globalThis as any).__wcv.snapshot().focused)
      await body(app, page, launchRow)
    } catch (error) {
      launchRow.error = String(error)
      throw error
    } finally {
      pids = await app.evaluate(() => (globalThis as any).__wcv.allPids()).catch(() => [])
      await app.evaluate(() => (globalThis as any).__wcv.shutdown()).catch(() => {})
      const closed = await Promise.race([app.close().then(() => true), wait(5000).then(() => false)])
      if (!closed) { try { app.process().kill('SIGKILL') } catch { /* gone */ } for (const pid of pids) { try { process.kill(pid, 'SIGKILL') } catch { /* gone */ } } }
      launchRow.forcedCleanup = !closed
      await wait(500)
      launchRow.pidsAlive = pids.filter(pid => { try { process.kill(pid, 0); return true } catch { return false } })
      rmSync(copy.root, { recursive: true, force: true })
      save()
    }
  }

  // Restore native focus outside timing (as prior harnesses do); every refocus is recorded.
  let refocuses = 0
  async function ensureFocus(app: ElectronApplication) {
    if (await app.evaluate(() => (globalThis as any).__wcv.snapshot().focused)) return
    refocuses++
    await app.evaluate(() => (globalThis as any).__wcv.focusWindow())
    await wait(800)
  }

  async function timedGesture(app: ElectronApplication, page: Page, opts: any) {
    await ensureFocus(app)
    const gpuBefore = gpuDevice()
    const focusBefore = await app.evaluate(() => (globalThis as any).__wcv.snapshot().focused)
    const result: any = await page.evaluate(o => (window as any).__bed.runGesture(o), opts)
    const focusAfter = await app.evaluate(() => (globalThis as any).__wcv.snapshot().focused)
    const samples = await app.evaluate((_e, since) => (globalThis as any).__wcv.samplesSince(since), result.startedWall)
    const captures = await app.evaluate((_e, since) => (globalThis as any).__wcv.capturesSince(since), result.startedWall)
    const layouts = await app.evaluate((_e, since) => (globalThis as any).__wcv.layoutCallsSince(since), result.startedWall)
    const lags = await app.evaluate((_e, since) => (globalThis as any).__wcv.lagsSince(since), result.startedWall)
    const activeSamples = samples.filter((s: any) => s.at <= result.startedWall + result.durationMs)
    const frames = result.frames; delete result.frames
    return { ...result, focusBefore, focusAfter, performanceValid: focusBefore && focusAfter && activeSamples.every((s: any) => s.focused),
      resources: resourceSummary(activeSamples), gpuDeviceUtil: { before: gpuBefore, after: gpuDevice() },
      captures, captureCost: { capture: summarize(captures.filter((c: any) => c.ok).map((c: any) => c.durMs)), encode: summarize(captures.filter((c: any) => c.ok).map((c: any) => c.encMs)), failures: captures.filter((c: any) => !c.ok).length },
      layoutIpc: layouts.length ? { count: layouts.length, sendToApplyMs: summarize(layouts.map((l: any) => l.appliedAt - l.sentAt)), boundsMs: summarize(layouts.map((l: any) => l.boundsMs)), zoomMs: summarize(layouts.map((l: any) => l.zoomMs)) } : null,
      browserMainLags: lags.map((l: any) => ({ t: l.at - result.startedWall, gapMs: Math.round(l.gapMs) })),
      worstFrames: [...frames].sort((a: any, b: any) => b.dt - a.dt).slice(0, 8) }
  }

  // ---------------- fixture launches: one per mode ----------------
  for (const mode of modes) {
    await launch(mode, 'fixture', async (app, page, launchRow) => {
      for (const count of [1, 4]) {
        await page.evaluate(n => (window as any).__bed.setup(n), count)
        await wait(1500)
        const rest = await screen(app, images, `${mode}-n${count}-rest`)
        const rects: Rect[] = await page.evaluate(() => (window as any).__bed.rects())
        const restAlign = rects.map(r => alignment(rest, { x: r.x - RING - 6, y: r.y - RING - 6, width: r.width + 2 * RING + 12, height: r.height + 2 * RING + 12 }))
        doc.rows.push({ kind: 'rest-alignment', mode, count, align: restAlign, snapshot: await app.evaluate(() => (globalThis as any).__wcv.snapshot()) }); save()
        for (const action of ['pan', 'zoom']) {
          for (let rep = 1; rep <= reps; rep++) {
            await page.evaluate(() => (window as any).__bed.resetView())
            await wait(1300)
            const row = { kind: 'fixture-gesture', mode, count, action, rep, ...(await timedGesture(app, page, { action })) }
            doc.rows.push(row); save()
            console.log('WCV', mode, count, action, rep, JSON.stringify({ ft: row.frameTime, rec: row.recoveryTime, valid: row.performanceValid, ev: row.events?.map((e: any) => [e.kind, Math.round(e.ackLatencyMs ?? -1), Math.round(e.hitchMaxMs ?? -1)]), follow: row.followStats?.rectErrorPx }))
          }
        }
        if (count === 4) {
          await page.evaluate(() => (window as any).__bed.resetView()); await wait(1500)
          const since = Date.now()
          const restRow: any = await page.evaluate(() => (window as any).__bed.collectRest(4000))
          restRow.captures = await app.evaluate((_e, s) => (globalThis as any).__wcv.capturesSince(s), since)
          restRow.resources = resourceSummary(await app.evaluate((_e, s) => (globalThis as any).__wcv.samplesSince(s), since))
          doc.rows.push({ kind: 'rest-frames', mode, count, ...restRow }); save()
        }
      }

      // ---- visual alignment during motion (untimed; screencapture perturbs timing) ----
      await page.evaluate(() => (window as any).__bed.setup(1)); await wait(1500)
      for (const action of ['pan', 'zoom']) {
        await page.evaluate(() => (window as any).__bed.resetView()); await wait(1300)
        await ensureFocus(app)
        const moving = page.evaluate(a => (window as any).__bed.runGesture({ action: a, recoveryMs: 1500 }), action)
        const motion: any[] = []
        for (let k = 0; k < 6; k++) {
          await wait(450)
          const s = await screen(app, images, `${mode}-align-${action}-${k}`)
          motion.push({ k, ...alignment(s) })
        }
        const gestureResult: any = await moving
        const settled = alignment(await screen(app, images, `${mode}-align-${action}-settled`))
        doc.rows.push({ kind: 'motion-alignment', mode, action, motion, settled, final: gestureResult.final, events: gestureResult.events, snapshot: await app.evaluate(() => (globalThis as any).__wcv.snapshot()) }); save()
        console.log('WCV-ALIGN', mode, action, JSON.stringify({ motion: motion.map(m => m.ok ? [m.errCss?.toFixed(1), m.greenFraction?.toFixed(2)] : 'n/a'), settled: [settled.errCss, settled.greenFraction] }))
      }

      // ---- DOM overlay (menu) above the panel ----
      await page.evaluate(() => (window as any).__bed.setup(1)); await wait(1500)
      await ensureFocus(app)
      const menuRect: Rect = await page.evaluate(() => (window as any).__bed.setMenu(true))
      await wait(400)
      const withMenu = await screen(app, images, `${mode}-menu`)
      const sampleMenu = (s: Shot) => { let n = 0; for (const fx of [.25, .5, .75]) for (const fy of [.25, .5, .75]) if (isOrange(px(s, Math.round((menuRect.x + menuRect.width * fx) * s.scale), Math.round((menuRect.y + menuRect.height * fy) * s.scale)))) n++; return n / 9 }
      const menuVisible = sampleMenu(withMenu)
      await page.evaluate(() => (window as any).__bed.setMenu(false)); await wait(600)
      const afterMenu = alignment(await screen(app, images, `${mode}-menu-closed`))
      doc.rows.push({ kind: 'overlay', mode, menuVisibleFraction: menuVisible, afterMenu, snapshot: await app.evaluate(() => (globalThis as any).__wcv.snapshot()) }); save()

      // ---- keyboard focus handoff and hidden-page behaviour across a swap ----
      await ensureFocus(app)
      const focus: any = { mode }
      focus.focusedInput = await app.evaluate(() => (globalThis as any).__wcv.focusInput(0))
      await app.evaluate(() => (globalThis as any).__wcv.typeKey('a')); await wait(200)
      focus.beforeGesture = await app.evaluate(() => (globalThis as any).__wcv.inspect(0))
      const moving = page.evaluate(() => (window as any).__bed.runGesture({ action: 'pan', durationMs: 1600, recoveryMs: 1000 }))
      await wait(500)
      focus.midGestureA = await app.evaluate(() => (globalThis as any).__wcv.inspect(0))
      await app.evaluate(() => (globalThis as any).__wcv.typeKey('b'))
      await wait(500)
      focus.midGestureB = await app.evaluate(() => (globalThis as any).__wcv.inspect(0))
      focus.gesture = await moving; delete focus.gesture.frames
      await app.evaluate(() => (globalThis as any).__wcv.typeKey('c')); await wait(200)
      focus.after = await app.evaluate(() => (globalThis as any).__wcv.inspect(0))
      focus.hiddenRafPerSec = (focus.midGestureB.drawnFrames - focus.midGestureA.drawnFrames) / 0.5
      doc.rows.push({ kind: 'focus', ...focus }); save()
      launchRow.focusedAtEnd = await app.evaluate(() => (globalThis as any).__wcv.snapshot().focused)
      launchRow.refocuses = refocuses; refocuses = 0
    })
  }

  // ---------------- cold GitHub load during a gesture: fresh Electron copy + profile per case ----------------
  for (const spec of github) {
    const [mode, action, variant] = spec.split(':')
    const captureOnHide = variant !== 'nocap'
    await launch(mode, `github-${action}${variant ? '-' + variant : ''}`, async (app, page, launchRow) => {
      await page.evaluate(() => (window as any).__bed.setup(1))
      await wait(1500)
      // Warm-up: one short pan so the first swap's cold-shader cost (fresh GPU cache identity) is not attributed to the load.
      await page.evaluate(() => (window as any).__bed.runGesture({ action: 'pan', durationMs: 600, recoveryMs: 400 }))
      await page.evaluate(() => (window as any).__bed.resetView())
      await wait(2000) // swap: a fresh periodic placeholder exists
      await ensureFocus(app)
      launchRow.refocuses = refocuses; refocuses = 0
      const moving = page.evaluate(o => (window as any).__bed.runGesture(o), { action, waitResponse: true, captureOnHide })
      void moving.catch(() => {})
      await wait(200)
      await app.evaluate((_e, url) => (globalThis as any).__wcv.navigate(url), 'https://github.com/')
      const row: any = { kind: 'github-gesture', mode, action, variant: variant ?? null, captureOnHide }
      try {
        const measured = await (async () => {
          const gpuBefore = gpuDevice()
          const r: any = await moving
          const samples = await app.evaluate((_e, since) => (globalThis as any).__wcv.samplesSince(since), r.startedWall)
          const frames = r.frames; delete r.frames
          return { ...r, gpuDeviceUtil: { before: gpuBefore, after: gpuDevice() }, resources: resourceSummary(samples.filter((s: any) => s.at <= r.startedWall + r.durationMs)), performanceValid: samples.every((s: any) => s.focused),
            captures: await app.evaluate((_e, since) => (globalThis as any).__wcv.capturesSince(since), r.startedWall),
            browserMainLags: (await app.evaluate((_e, since) => (globalThis as any).__wcv.lagsSince(since), r.startedWall)).map((l: any) => ({ t: l.at - r.startedWall, gapMs: Math.round(l.gapMs) })),
            worstFrames: [...frames].sort((a: any, b: any) => b.dt - a.dt).slice(0, 10), framesOver25: frames.filter((f: any) => f.dt > 25).map((f: any) => ({ t: Math.round(f.t), dt: Math.round(f.dt * 10) / 10, active: f.active })) }
        })()
        Object.assign(row, measured)
        row.responseInfo = (await app.evaluate(() => (globalThis as any).__wcv.snapshot())).response
        await expect.poll(async () => (await app.evaluate(() => (globalThis as any).__wcv.inspect(0))).textLength, { timeout: 20000 }).toBeGreaterThan(200)
        row.page = await app.evaluate(() => (globalThis as any).__wcv.inspect(0))
        await wait(1000)
        const shot = await screen(app, images, `github-${mode}-${action}-after`)
        const rects: Rect[] = await page.evaluate(() => (window as any).__bed.rects())
        const r = rects[0]
        let green = 0, nonDark = 0
        for (let gy = 1; gy <= 9; gy++) for (let gx = 1; gx <= 9; gx++) {
          const p = px(shot, Math.round((r.x + r.width * gx / 10) * shot.scale), Math.round((r.y + r.height * gy / 10) * shot.scale))
          if (isGreen(p)) green++
          if (Math.max(...p) > 60) nonDark++
        }
        row.afterPixels = { greenFraction: green / 81, nonDarkFraction: nonDark / 81 }
        row.valid = row.page.url.startsWith('https://github.com') && row.page.textLength > 200 && row.responseInfo?.releasedAt && !row.responseInfo?.failure
      } catch (error) {
        row.error = String(error); row.valid = false
      }
      doc.rows.push(row); save()
      console.log('WCV-GITHUB', mode, action, JSON.stringify({ ft: row.frameTime, rec: row.recoveryTime, ev: row.events?.map((e: any) => [e.kind, Math.round(e.ackLatencyMs ?? -1), Math.round(e.hitchMaxMs ?? -1)]), valid: row.valid, perf: row.performanceValid, error: row.error }))
    })
  }
  save()
})
