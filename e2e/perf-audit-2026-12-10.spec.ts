// Opt-in profile behind docs/performance/perf-audit-2026-12-10.md: measures
// where CPU, GPU and RAM go (idle, hidden, per panel type, browser debugger,
// terminal renderers, zoom/pan, blur) on the built app.
//
//   CATE_PERF_AUDIT=1 npx playwright test e2e/perf-audit-2026-12-10.spec.ts --workers=1
//
// Writes JSON to output/perf-audit/<test>.json. Every child process the
// Electron main process (patched in place) and the workspace daemons (run
// under e2e/fixtures/spawn-log-node.sh) spawn is logged.

import { test } from '@playwright/test'
import type { ElectronApplication, Page } from 'playwright'
import { mkdirSync, writeFileSync, readFileSync, existsSync, readdirSync, symlinkSync } from 'node:fs'
import { execFileSync, spawn } from 'node:child_process'
import http from 'node:http'
import path from 'node:path'
import { closeApp, launchApp, makeHome, makeProject, openWorkspace, addCanvas, stopRuntimes, seedOnCanvas, expectTerminalText, REPO_ROOT } from './fixtures/electron-app'
import { create, installPerfHelpers, waitForPty, waitForBrowserGuest } from './fixtures/perf-helpers'

const ENABLED = process.env.CATE_PERF_AUDIT === '1'
const WINDOW_MS = Number(process.env.CATE_PERF_AUDIT_WINDOW_MS ?? 20_000)
const OUT = path.join(REPO_ROOT, 'output', 'perf-audit')

function write(name: string, data: unknown) {
  mkdirSync(OUT, { recursive: true })
  writeFileSync(path.join(OUT, `${name}.json`), JSON.stringify(data, null, 2))
  console.log(`[perf-audit] ${name}`, JSON.stringify(data).slice(0, 4000))
}

// ---------------------------------------------------------------------------
// Probes
// ---------------------------------------------------------------------------

interface Proc { type: string; pid: number; cpuSeconds: number; workingSetKiB: number; role: string }

/** Every Electron process with a role: main, renderer (main window), gpu,
 *  guest (a webview), utility, other. */
async function processes(app: ElectronApplication): Promise<Proc[]> {
  return app.evaluate(({ app, BrowserWindow, webContents }) => {
    const rendererPids = new Set(BrowserWindow.getAllWindows().map((w) => w.webContents.getOSProcessId()))
    const guestPids = new Set(webContents.getAllWebContents().filter((w) => w.getType() === 'webview').map((w) => w.getOSProcessId()))
    return app.getAppMetrics().map((m) => ({
      type: m.type, pid: m.pid,
      cpuSeconds: m.cpu.cumulativeCPUUsage ?? 0,
      workingSetKiB: m.memory.workingSetSize,
      role: m.type === 'Browser' ? 'main' : m.type === 'GPU' ? 'gpu' : rendererPids.has(m.pid) ? 'renderer' : guestPids.has(m.pid) ? 'guest' : m.type === 'Utility' ? 'utility' : 'other',
    }))
  })
}

function daemonPids(home: string): number[] {
  const dir = path.join(home, '.cate', 'workspaces')
  if (!existsSync(dir)) return []
  return readdirSync(dir).flatMap((id) => {
    try {
      const pid = (JSON.parse(readFileSync(path.join(dir, id, 'runtime.json'), 'utf8')) as { pid?: number }).pid
      if (!pid) return []
      process.kill(pid, 0)
      return [pid]
    } catch { return [] }
  })
}

/** CPU seconds (user+sys) and RSS of pids, from ps. */
function psStats(pids: number[]): { cpuSeconds: number; rssMiB: number } {
  if (!pids.length) return { cpuSeconds: 0, rssMiB: 0 }
  const out = execFileSync('ps', ['-o', 'cputime=,rss=', '-p', pids.join(',')], { encoding: 'utf8' })
  let cpu = 0; let rss = 0
  for (const line of out.trim().split('\n')) {
    const [time, kb] = line.trim().split(/\s+/)
    const parts = time.split(':').map(Number)
    cpu += parts.length === 3 ? parts[0] * 3600 + parts[1] * 60 + parts[2] : parts[0] * 60 + parts[1]
    rss += Number(kb)
  }
  return { cpuSeconds: cpu, rssMiB: +(rss / 1024).toFixed(1) }
}

function footprintMiB(pid: number): number | null {
  try {
    const m = /phys_footprint:\s*(\d+)/.exec(execFileSync('footprint', ['-f', 'bytes', '-p', String(pid)], { encoding: 'utf8' }))
    return m ? +(Number(m[1]) / 1048576).toFixed(1) : null
  } catch { return null }
}

function spawnLines(logFile: string): { t: number; who: string; file: string; args: string[] }[] {
  if (!existsSync(logFile)) return []
  return readFileSync(logFile, 'utf8').trim().split('\n').filter(Boolean).map((l) => JSON.parse(l))
}

async function runtimePerf(page: Page, workspaceId?: string) {
  return page.evaluate((ws) => window.__cateE2E!.call('runtime', 'perf', undefined, ws ?? undefined), workspaceId ?? null)
    .catch(() => null) as Promise<{ cpu: number; rssMB: number; counters: Record<string, number>; eventLoop: { p95Ms: number; maxMs: number } } | null>
}

interface Ctx { app: ElectronApplication; page: Page; home: string; spawnLog: string }

/** Resource use over `ms`: CPU as percent of one core per process role, the
 *  daemons' CPU and RSS, and every spawn in the window. */
async function measure(ctx: Ctx, label: string, ms = WINDOW_MS) {
  const daemons = daemonPids(ctx.home)
  await runtimePerf(ctx.page) // resets the runtime's window
  const before = await processes(ctx.app)
  const dBefore = psStats(daemons)
  const spawnsBefore = spawnLines(ctx.spawnLog).length
  const t0 = Date.now()
  await new Promise((r) => setTimeout(r, ms))
  const elapsed = Date.now() - t0
  const after = await processes(ctx.app)
  const dAfter = psStats(daemons)
  const perf = await runtimePerf(ctx.page)
  const spawns = spawnLines(ctx.spawnLog).slice(spawnsBefore)
  const pct = (s: number) => +((s / (elapsed / 1000)) * 100).toFixed(2)
  const roles = ['main', 'renderer', 'gpu', 'guest', 'utility', 'other']
  const cpu: Record<string, number> = {}
  const mem: Record<string, number> = {}
  for (const role of roles) {
    const pids = new Set(after.filter((p) => p.role === role).map((p) => p.pid))
    const sum = (list: Proc[]) => list.filter((p) => pids.has(p.pid)).reduce((n, p) => n + p.cpuSeconds, 0)
    cpu[role] = pct(sum(after) - sum(before))
    mem[role] = +(after.filter((p) => p.role === role).reduce((n, p) => n + p.workingSetKiB, 0) / 1024).toFixed(1)
  }
  cpu.app = +Object.values(cpu).reduce((a, b) => a + b, 0).toFixed(2)
  cpu.daemons = pct(dAfter.cpuSeconds - dBefore.cpuSeconds)
  const bySpawn: Record<string, number> = {}
  for (const s of spawns) {
    const key = `${s.who}:${path.basename(s.file ?? '?')}`
    bySpawn[key] = (bySpawn[key] ?? 0) + 1
  }
  const perMinute = Object.fromEntries(Object.entries(bySpawn).map(([k, n]) => [k, +(n * 60_000 / elapsed).toFixed(1)]))
  return {
    label, seconds: +(elapsed / 1000).toFixed(1),
    cpuPctOfCore: cpu,
    workingSetMiB: mem,
    daemons: { count: daemons.length, rssMiB: dAfter.rssMiB },
    runtime: perf ? { cpu: +perf.cpu.toFixed(2), rssMB: +perf.rssMB.toFixed(1), counters: perf.counters, eventLoopMaxMs: +perf.eventLoop.maxMs.toFixed(1) } : null,
    spawnsPerMinute: perMinute,
  }
}

async function showWindow(app: ElectronApplication) {
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().forEach((w) => { if (w.isMinimized()) w.restore(); w.show(); w.focus() }))
  await new Promise((r) => setTimeout(r, 1500))
}
/** Minimizes every window; an e2e app has no Dock icon, so a window that
 *  will not minimize is hidden instead (what Cmd+H or occlusion does). */
async function minimize(app: ElectronApplication) {
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().forEach((w) => w.minimize()))
  await new Promise((r) => setTimeout(r, 1500))
  const state = await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().map((w) => {
    const minimized = w.isMinimized()
    if (!minimized) w.hide()
    return { minimized, visible: w.isVisible() }
  }))
  console.log('[perf-audit] minimize ->', JSON.stringify(state))
  await new Promise((r) => setTimeout(r, 1500))
}

/** Logs Electron main's spawns to the same file as spawn-log.cjs does. */
async function patchMainSpawns(app: ElectronApplication, file: string) {
  await app.evaluate((_e, file) => {
    const cp = process.getBuiltinModule('node:child_process') as typeof import('node:child_process')
    const fs = process.getBuiltinModule('node:fs') as typeof import('node:fs')
    const proto = cp.ChildProcess.prototype as unknown as { spawn(o: { file?: string; args?: string[] }): unknown; __perfPatched?: boolean }
    if (proto.__perfPatched) return
    proto.__perfPatched = true
    const original = proto.spawn
    proto.spawn = function (this: unknown, o: { file?: string; args?: string[] }) {
      try { fs.appendFileSync(file, JSON.stringify({ t: Date.now(), who: 'main', pid: process.pid, file: o?.file, args: o?.args?.slice(1, 4) ?? [] }) + '\n') } catch { /* profiling */ }
      return original.apply(this, [o])
    }
  }, file)
}

async function launch(opts: { files?: Record<string, string>; git?: boolean; env?: Record<string, string> } = {}): Promise<Ctx & { workspaceId: string; project: string }> {
  const home = makeHome()
  const spawnLog = path.join(home, 'spawns.jsonl')
  const project = makeProject(home, { git: opts.git ?? true, files: opts.files ?? { 'notes.md': '# Notes\n' } })
  const { electronApp, mainWindow, workspaceId } = await launchApp({
    home, workspace: project,
    // The daemon runs under a Node wrapper that preloads the spawn logger;
    // Electron main is patched in place (it ignores NODE_OPTIONS --require).
    env: { CATE_SPAWN_LOG: spawnLog, CATE_REAL_NODE: process.execPath, CATE_RUNTIME_NODE: path.join(REPO_ROOT, 'e2e', 'fixtures', 'spawn-log-node.sh'), ...opts.env },
  })
  await electronApp.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().forEach((w) => { w.setBounds({ x: 40, y: 40, width: 1600, height: 1000 }); w.show(); w.focus() }))
  await installPerfHelpers(mainWindow)
  await patchMainSpawns(electronApp, spawnLog)
  return { app: electronApp, page: mainWindow, home, spawnLog, workspaceId: workspaceId!, project }
}

/** Appends a fixed element; returns a remover. */
async function inject(page: Page, html: string) {
  await page.evaluate((html) => {
    const host = document.createElement('div')
    host.className = '__perf_probe'
    host.innerHTML = html
    document.body.appendChild(host)
  }, html)
  return () => page.evaluate(() => document.querySelectorAll('.__perf_probe').forEach((e) => e.remove()))
}

const SHIMMER = (label: string, top: number) => `<span class="cate-shimmer truncate" style="position:fixed;left:300px;top:${top}px;z-index:99999;display:block;width:200px;font:13px system-ui">${label}<span aria-hidden="true" class="cate-shimmer-band"><span class="cate-shimmer-copy">${label}</span></span></span>`

/** Longest rAF gap and percentiles while `drive(t)` runs each frame for `ms`. */
async function frames(page: Page, ms: number, drive: string) {
  return page.evaluate(async ({ ms, drive }) => {
    const step = new Function('t', 'h', drive) as (t: number, h: unknown) => void
    const times: number[] = []
    let last = performance.now()
    const start = last
    await new Promise<void>((resolve) => {
      const tick = (now: number) => {
        times.push(now - last); last = now
        step((now - start) / 1000, window.__cateE2E)
        if (now - start < ms) requestAnimationFrame(tick); else resolve()
      }
      requestAnimationFrame(tick)
    })
    const sorted = [...times].sort((a, b) => a - b)
    const q = (p: number) => +sorted[Math.min(sorted.length - 1, Math.floor(p * sorted.length))].toFixed(1)
    return { frames: times.length, fps: +(times.length / (ms / 1000)).toFixed(1), p50: q(0.5), p95: q(0.95), max: +sorted[sorted.length - 1].toFixed(1), over20ms: times.filter((t) => t > 20).length }
  }, { ms, drive })
}

async function cdpMetrics(page: Page) {
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('Performance.enable')
  return {
    async read() {
      const { metrics } = await cdp.send('Performance.getMetrics') as { metrics: { name: string; value: number }[] }
      return Object.fromEntries(metrics.map((m) => [m.name, m.value])) as Record<string, number>
    },
    detach: () => cdp.detach(),
  }
}
function metricDelta(a: Record<string, number>, b: Record<string, number>) {
  const ms = (k: string) => +((b[k] - a[k]) * 1000).toFixed(1)
  return { scriptMs: ms('ScriptDuration'), layoutMs: ms('LayoutDuration'), styleMs: ms('RecalcStyleDuration'), taskMs: ms('TaskDuration'), layouts: b.LayoutCount - a.LayoutCount, styles: b.RecalcStyleCount - a.RecalcStyleCount }
}

// ---------------------------------------------------------------------------

test.describe('perf audit 2026-12-10 (opt-in)', () => {
  test.skip(!ENABLED, 'set CATE_PERF_AUDIT=1')
  test.setTimeout(30 * 60_000)

  test('A idle, hidden, per panel type, agent shimmer, many workspaces', async () => {
    const files: Record<string, string> = { 'notes.md': '# Notes\n' + 'Some text.\n'.repeat(200) }
    for (let i = 0; i < 40; i++) files[`src/file-${i}.ts`] = `export const v${i} = ${i}\n`
    const ctx = await launch({ files })
    const results: unknown[] = []
    const ram: unknown[] = []
    const renderer = async () => (await processes(ctx.app)).find((p) => p.role === 'renderer')!.pid
    const snapRam = async (label: string) => {
      const procs = await processes(ctx.app)
      const guests = procs.filter((p) => p.role === 'guest').map((p) => footprintMiB(p.pid) ?? 0)
      ram.push({
        label,
        rendererMiB: footprintMiB(await renderer()),
        gpuMiB: footprintMiB(procs.find((p) => p.role === 'gpu')?.pid ?? 0),
        mainMiB: footprintMiB(procs.find((p) => p.role === 'main')?.pid ?? 0),
        guestsMiB: +guests.reduce((a, b) => a + b, 0).toFixed(1),
        daemonsMiB: +daemonPids(ctx.home).map((p) => footprintMiB(p) ?? 0).reduce((a, b) => a + b, 0).toFixed(1),
      })
    }
    try {
      await ctx.page.waitForTimeout(5000)
      await snapRam('empty canvas')
      results.push(await measure(ctx, 'A1 empty canvas, focused'))

      const term = await create(ctx.page, 'terminal', { x: 40, y: 40 })
      await waitForPty(ctx.page, term.panelId)
      await ctx.page.waitForTimeout(4000)
      await snapRam('+ terminal')
      results.push(await measure(ctx, 'A2 + 1 idle terminal, focused'))

      await create(ctx.page, 'editor', { x: 760, y: 40 }, { filePath: 'notes.md' })
      await ctx.page.waitForTimeout(4000)
      await snapRam('+ editor')

      // git changes so the review lists something
      execFileSync('bash', ['-c', 'for i in $(seq 0 39); do echo "// changed" >> src/file-$i.ts; done'], { cwd: ctx.project })
      await create(ctx.page, 'review', { x: 40, y: 560 })
      await ctx.page.waitForTimeout(6000)
      await snapRam('+ review')
      results.push(await measure(ctx, 'A3 + editor + review (agent availability watch), focused'))

      await create(ctx.page, 'browser', { x: 760, y: 560 }, { url: 'about:blank' })
      await ctx.page.waitForTimeout(5000)
      await snapRam('+ browser (about:blank)')
      results.push(await measure(ctx, 'A4 + browser about:blank, focused'))

      await minimize(ctx.app)
      results.push(await measure(ctx, 'A5 same, minimized'))
      await showWindow(ctx.app)

      // A running agent shows its shimmering title in ~4 places.
      let remove = await inject(ctx.page, [60, 90, 120, 150].map((y) => SHIMMER('claude: fix the flaky tests', y)).join(''))
      results.push(await measure(ctx, 'A6 + shimmer x4 (one running agent), focused'))
      await minimize(ctx.app)
      results.push(await measure(ctx, 'A7 + shimmer x4, minimized'))
      await showWindow(ctx.app)
      await remove()
      remove = await inject(ctx.page, SHIMMER('claude: fix the flaky tests', 60))
      results.push(await measure(ctx, 'A7b one shimmer only, focused'))
      await remove()
      remove = await inject(ctx.page, '<span class="inline-flex animate-spin" style="position:fixed;left:300px;top:60px;z-index:99999"><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></svg></span>')
      results.push(await measure(ctx, 'A7c one Spinner (animate-spin), focused'))
      await remove()
      remove = await inject(ctx.page, '<div class="animate-pulse" style="position:fixed;left:300px;top:60px;z-index:99999;width:16px;height:16px;background:#888"></div>')
      results.push(await measure(ctx, 'A7d one animate-pulse dot, focused'))
      await remove()
      // A static busy dot instead, for comparison.
      remove = await inject(ctx.page, [60, 90, 120, 150].map((y) => `<span style="position:fixed;left:300px;top:${y}px;z-index:99999;width:6px;height:6px;border-radius:3px;background:#3b82f6"></span>`).join(''))
      results.push(await measure(ctx, 'A8 static busy dots x4 instead, focused'))
      await remove()

      // Not focused but visible (another window on top) is the common case.
      await ctx.app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().forEach((w) => w.blur()))
      results.push(await measure(ctx, 'A9 all panels, window blurred (not minimized)'))
      await showWindow(ctx.app)

      // More workspaces, each with a terminal.
      for (let i = 0; i < 4; i++) {
        const dir = makeProject(ctx.home, { name: `proj${i}`, git: true, files: { 'a.txt': 'a\n' } })
        await openWorkspace(ctx.page, dir)
        await addCanvas(ctx.page)
        const t = await create(ctx.page, 'terminal', { x: 40, y: 40 })
        await waitForPty(ctx.page, t.panelId)
      }
      await ctx.page.waitForTimeout(8000)
      await snapRam('5 workspaces, 1 terminal each (+ first one\'s panels)')
      results.push(await measure(ctx, 'A10 5 workspaces open, focused'))

      // Document op cost: 300 node moves on a document with ~5 panels.
      await ctx.page.evaluate((id) => window.__cateE2E!.selectWorkspace(id), ctx.workspaceId)
      await ctx.page.waitForTimeout(2000)
      const nodeId = term.nodeId
      const d0 = psStats(daemonPids(ctx.home))
      const t0 = Date.now()
      for (let i = 0; i < 300; i++) await ctx.page.evaluate(({ nodeId, i }) => window.__cateE2E!.moveNode(nodeId, { x: 40 + (i % 50), y: 40 }), { nodeId, i })
      await ctx.page.waitForTimeout(1500)
      const d1 = psStats(daemonPids(ctx.home))
      results.push({ label: 'A11 300 moveNode ops', wallMs: Date.now() - t0, daemonCpuSeconds: +(d1.cpuSeconds - d0.cpuSeconds).toFixed(2) })

      // Whole-run spawn census.
      const census: Record<string, number> = {}
      for (const s of spawnLines(ctx.spawnLog)) census[`${s.who}:${path.basename(s.file ?? '?')} ${s.args.slice(0, 2).join(' ')}`.trim()] = (census[`${s.who}:${path.basename(s.file ?? '?')} ${s.args.slice(0, 2).join(' ')}`.trim()] ?? 0) + 1
      write('A-idle', { results, ram, spawnCensus: census })
    } finally {
      await closeApp(ctx.app, { home: ctx.home })
    }
  })

  test('B browser: debugger, off-screen, hidden, hover', async () => {
    // A typical app page: a timer re-rendering a list and a rAF animation.
    const PAGE = `<!doctype html><html><body><canvas id=c width=300 height=150></canvas><ul id=l></ul><script>
      const l = document.getElementById('l')
      for (let i = 0; i < 300; i++) l.appendChild(document.createElement('li'))
      setInterval(() => { for (const li of l.children) li.textContent = 'row ' + Math.random().toString(36).slice(2) }, 100)
      const g = document.getElementById('c').getContext('2d'); let x = 0
      const f = () => { g.clearRect(0,0,300,150); g.fillRect((x++ % 300), 50, 20, 20); requestAnimationFrame(f) }; f()
    </script></body></html>`
    const STATIC = '<!doctype html><html><body><h1>static</h1><p>nothing runs here</p></body></html>'
    const server = http.createServer((req, res) => { res.setHeader('content-type', 'text/html'); res.end(req.url?.startsWith('/static') ? STATIC : PAGE) })
    await new Promise<void>((r) => server.listen(0, '127.0.0.1', r))
    const port = (server.address() as { port: number }).port
    const ctx = await launch()
    const results: unknown[] = []
    try {
      const b = await create(ctx.page, 'browser', { x: 400, y: 80 }, { url: `http://127.0.0.1:${port}/app` })
      const guestId = await waitForBrowserGuest(ctx.page, b.panelId)
      await ctx.page.waitForTimeout(6000)
      const dbg = (code: string) => ctx.app.evaluate(async ({ webContents }, { id, code }) => {
        const wc = webContents.fromId(id)!
        return (new Function('wc', `return (async () => { ${code} })()`))(wc)
      }, { id: guestId, code })
      results.push({ attached: await dbg('return wc.debugger.isAttached()') })
      results.push(await measure(ctx, 'B1 busy page on screen, debugger attached (default)', 15_000))
      await dbg("await wc.debugger.sendCommand('Accessibility.disable').catch(()=>{}); await wc.debugger.sendCommand('Network.disable').catch(()=>{})")
      results.push(await measure(ctx, 'B2 same, Accessibility+Network disabled', 15_000))
      await dbg('wc.debugger.detach()')
      results.push(await measure(ctx, 'B3 same, debugger detached', 15_000))

      await ctx.page.evaluate(() => window.__cateE2E!.setViewport({ x: -30000, y: -30000 }))
      await ctx.page.waitForTimeout(3000)
      const mounted = await ctx.page.evaluate((p) => !!document.querySelector(`[data-browser-surface="${p}"] webview`), b.panelId)
      results.push({ offscreenStillMounted: mounted })
      results.push(await measure(ctx, 'B4 browser panned off-screen', 15_000))
      await ctx.page.evaluate(() => window.__cateE2E!.resetViewport())
      await minimize(ctx.app)
      results.push(await measure(ctx, 'B5 window minimized', 15_000))
      await showWindow(ctx.app)

      // Hover cost: sweep the pointer over the sidebar with and without a browser surface.
      const sweep = async () => {
        const m = await cdpMetrics(ctx.page)
        const a = await m.read()
        for (let i = 0; i < 300; i++) await ctx.page.mouse.move(20 + (i % 10) * 18, 80 + ((i * 37) % 600))
        const r = metricDelta(a, await m.read())
        await m.detach()
        return r
      }
      results.push({ label: 'B6 300 pointer moves over sidebar, browser present', ...(await sweep()) })

      // Footprint per extra live guest: 5 more static pages, then pan them off-screen.
      const fp = async () => {
        const procs = await processes(ctx.app)
        return { guests: procs.filter((p) => p.role === 'guest').length, guestsMiB: +procs.filter((p) => p.role === 'guest').map((p) => footprintMiB(p.pid) ?? 0).reduce((a, c) => a + c, 0).toFixed(1) }
      }
      results.push({ label: 'B7 1 browser', ...(await fp()) })
      const offscreenNever = await create(ctx.page, 'browser', { x: 40000, y: 80 }, { url: `http://127.0.0.1:${port}/static-far` })
      await ctx.page.waitForTimeout(5000)
      results.push({ label: 'B7b browser created off-screen: guest mounted?', mounted: await ctx.page.evaluate((p) => !!document.querySelector(`[data-browser-surface="${p}"] webview`), offscreenNever.panelId) })
      for (let i = 0; i < 5; i++) {
        const p = await create(ctx.page, 'browser', { x: 60 + i * 60, y: 60 + i * 40 }, { url: `http://127.0.0.1:${port}/static${i}` })
        await waitForBrowserGuest(ctx.page, p.panelId)
      }
      await ctx.page.waitForTimeout(5000)
      results.push({ label: 'B8 6 browsers on screen (5 static + busy)', ...(await fp()) })
      results.push(await measure(ctx, 'B8b 6 browsers on screen, focused', 15_000))
      await ctx.page.evaluate(() => window.__cateE2E!.setViewport({ x: -30000, y: -30000 }))
      await ctx.page.waitForTimeout(5000)
      results.push({ label: 'B8c 6 browsers panned off-screen', ...(await fp()) })
      results.push(await measure(ctx, 'B8d 6 browsers off-screen, focused', 15_000))
      await ctx.page.evaluate(() => window.__cateE2E!.resetViewport())

      await ctx.page.evaluate((id) => window.__cateE2E!.propose({ kind: 'removePanels', ids: window.__cateE2E!.panels().filter((p) => p.type === 'browser').map((p) => p.id) }), b.panelId)
      await ctx.page.waitForTimeout(3000)
      results.push({ label: 'B9 300 pointer moves over sidebar, no browser', ...(await sweep()) })
    } finally {
      write('B-browser', results)
      server.close()
      await closeApp(ctx.app, { home: ctx.home })
    }
  })

  test('C terminals: webgl vs dom, throughput, scrollback RAM, zoom, pan, blur', async () => {
    const ctx = await launch()
    const results: unknown[] = []
    try {
      await ctx.page.evaluate(() => window.__cateE2E!.setZoom(0.5))
      const terms: { nodeId: string; panelId: string }[] = []
      for (let i = 0; i < 6; i++) {
        const t = await create(ctx.page, 'terminal', { x: 40 + (i % 3) * 760, y: 40 + Math.floor(i / 3) * 520 })
        await waitForPty(ctx.page, t.panelId)
        terms.push(t)
      }
      await ctx.page.waitForTimeout(4000)
      const renderers = await ctx.page.evaluate((ids) => ids.map((id) => {
        const node = document.querySelector(`[data-node-id="${id}"]`)
        const canvases = [...(node?.querySelectorAll('.xterm canvas') ?? [])] as HTMLCanvasElement[]
        const gl = canvases.some((c) => { try { return !!c.getContext('webgl2') && c.width > 0 } catch { return false } })
        return { id, webgl: gl, domRows: !!node?.querySelector('.xterm-rows') && !gl }
      }), terms.map((t) => t.nodeId))
      results.push({ label: 'C1 6 visible terminals: renderer per terminal', renderers })

      const LOOP = 'while :; do ls -la /usr/bin | head -60; sleep 0.03; done\r'
      const stop = async (nodeId: string) => { await ctx.page.evaluate((n) => window.__perfE2E!.writeNode(n, '\x03'), nodeId); await ctx.page.waitForTimeout(1500) }
      const glIdx = renderers.findIndex((r) => r.webgl)
      const domIdx = renderers.findIndex((r) => !r.webgl)
      if (glIdx >= 0) {
        await ctx.page.evaluate((n) => window.__perfE2E!.writeNode(n, 'clear; ' + 'while :; do ls -la /usr/bin | head -60; sleep 0.03; done\r'), terms[glIdx].nodeId)
        results.push(await measure(ctx, 'C2 one WebGL terminal streaming', 15_000))
        await stop(terms[glIdx].nodeId)
      }
      if (domIdx >= 0) {
        await ctx.page.evaluate(({ n, l }) => window.__perfE2E!.writeNode(n, 'clear; ' + l), { n: terms[domIdx].nodeId, l: LOOP })
        results.push(await measure(ctx, 'C3 one DOM-renderer terminal streaming', 15_000))
        await stop(terms[domIdx].nodeId)
      }
      // Same stream with the window minimized: does hidden output still render?
      await ctx.page.evaluate(({ n, l }) => window.__perfE2E!.writeNode(n, 'clear; ' + l), { n: terms[domIdx >= 0 ? domIdx : 0].nodeId, l: LOOP })
      await minimize(ctx.app)
      results.push(await measure(ctx, 'C4 DOM terminal streaming, window minimized', 15_000))
      await showWindow(ctx.app)
      // Blur over a streaming terminal: the modal backdrop vs a plain scrim.
      let remove = await inject(ctx.page, '<div style="position:fixed;inset:0;z-index:99998;background:rgba(0,0,0,.35);backdrop-filter:blur(6px)"></div>')
      results.push(await measure(ctx, 'C5 terminal streaming under full-window backdrop-blur(6px)', 15_000))
      await remove()
      remove = await inject(ctx.page, '<div style="position:fixed;inset:0;z-index:99998;background:rgba(0,0,0,.45)"></div>')
      results.push(await measure(ctx, 'C6 terminal streaming under plain scrim', 15_000))
      await remove()
      await stop(terms[domIdx >= 0 ? domIdx : 0].nodeId)

      // Throughput: 16 MB through one terminal; CPU split daemon vs app.
      const daemons = daemonPids(ctx.home)
      const p0 = await processes(ctx.app); const d0 = psStats(daemons); const t0 = Date.now()
      await ctx.page.evaluate((n) => window.__perfE2E!.writeNode(n, 'clear; head -c 12000000 /dev/zero | base64; echo DONE_$((6*7))\r'), terms[0].nodeId)
      await ctx.page.waitForFunction((p) => window.__cateE2E!.terminalText(p).then((t) => t.includes('DONE_42')), terms[0].panelId, { timeout: 180_000, polling: 250 })
      await ctx.page.waitForTimeout(1000)
      const p1 = await processes(ctx.app); const d1 = psStats(daemons)
      const cpuOf = (role: string) => +(p1.filter((p) => p.role === role).reduce((n, p) => n + p.cpuSeconds, 0) - p0.filter((p) => p.role === role).reduce((n, p) => n + p.cpuSeconds, 0)).toFixed(2)
      results.push({ label: 'C7 16 MB output through one terminal', wallMs: Date.now() - t0, cpuSeconds: { daemon: +(d1.cpuSeconds - d0.cpuSeconds).toFixed(2), renderer: cpuOf('renderer'), gpu: cpuOf('gpu'), main: cpuOf('main') } })

      // Scrollback RAM: fill every terminal with 5000 long lines.
      const before = { daemon: daemonPids(ctx.home).map((p) => footprintMiB(p) ?? 0).reduce((a, b) => a + b, 0), renderer: footprintMiB((await processes(ctx.app)).find((p) => p.role === 'renderer')!.pid) }
      for (const t of terms) await ctx.page.evaluate((n) => window.__perfE2E!.writeNode(n, 'clear; for i in $(seq 1 5000); do echo "line $i $(printf %0120d $i)"; done\r'), t.nodeId)
      await ctx.page.waitForTimeout(15_000)
      const after = { daemon: daemonPids(ctx.home).map((p) => footprintMiB(p) ?? 0).reduce((a, b) => a + b, 0), renderer: footprintMiB((await processes(ctx.app)).find((p) => p.role === 'renderer')!.pid) }
      results.push({ label: 'C8 6 terminals x 5000 lines scrollback', before, after })

      // Zoom steps with 6 mounted terminals full of text.
      const m = await cdpMetrics(ctx.page)
      const z0 = await m.read()
      const zoomFrames = await frames(ctx.page, 6000, "const z=[0.5,0.75,1,1.25,0.6,0.9][Math.floor(t)%6]; if (h.zoom()!==z) h.setZoom(z)")
      results.push({ label: 'C9 6 zoom steps over 6 s, 6 full terminals', frames: zoomFrames, ...metricDelta(z0, await m.read()) })

      // Pan per frame, minimap closed vs open.
      await ctx.page.evaluate(() => window.__cateE2E!.setZoom(0.5))
      await ctx.page.waitForTimeout(1500)
      const PAN = 'h.setViewport({ x: Math.sin(t*2)*400, y: Math.cos(t*2)*200 })'
      let a = await m.read()
      const panClosed = await frames(ctx.page, 5000, PAN)
      results.push({ label: 'C10 pan 5 s, minimap closed', frames: panClosed, ...metricDelta(a, await m.read()) })
      await ctx.page.keyboard.press('Meta+Shift+M')
      await ctx.page.waitForTimeout(1000)
      const minimapOpen = await ctx.page.evaluate(() => !!document.querySelector('[class*="backdrop-blur-[7px]"]'))
      a = await m.read()
      const panOpen = await frames(ctx.page, 5000, PAN)
      results.push({ label: 'C11 pan 5 s, minimap open', minimapOpen, frames: panOpen, ...metricDelta(a, await m.read()) })
      await m.detach()
    } finally {
      write('C-terminals', results)
      await closeApp(ctx.app, { home: ctx.home })
    }
  })

  // A/B: macOS CoreAnimation compositing (main/index.ts disables it) and
  // background throttling, for an animation and a busy browser page.
  // CATE_PERF_KEEP_CA=1 needs a temporary local patch: skip the
  // disable-features=CoreAnimationRenderer switch in main/index.ts when it is
  // set. The minimized rows are not valid here: with Playwright's CDP attached
  // the page stays "visible"; test F measures hidden windows without it.
  test('D compositor and throttling A/B', async () => {
    const keepCa = process.env.CATE_PERF_KEEP_CA === '1'
    const label = (keepCa ? 'D-coreanimation-on' : 'D-coreanimation-off') + (process.env.CATE_E2E_BACKGROUND_THROTTLING === '1' ? '-prodbackgrounding' : '')
    const PAGE = `<!doctype html><html><body><canvas id=c width=300 height=150></canvas><ul id=l></ul><script>
      const l = document.getElementById('l')
      for (let i = 0; i < 300; i++) l.appendChild(document.createElement('li'))
      setInterval(() => { for (const li of l.children) li.textContent = 'row ' + Math.random().toString(36).slice(2) }, 100)
      const g = document.getElementById('c').getContext('2d'); let x = 0
      const f = () => { g.clearRect(0,0,300,150); g.fillRect((x++ % 300), 50, 20, 20); requestAnimationFrame(f) }; f()
    </script></body></html>`
    const server = http.createServer((_req, res) => { res.setHeader('content-type', 'text/html'); res.end(PAGE) })
    await new Promise<void>((r) => server.listen(0, '127.0.0.1', r))
    const port = (server.address() as { port: number }).port
    const ctx = await launch({ env: { ...(keepCa ? { CATE_PERF_KEEP_CA: '1' } : {}), ...(process.env.CATE_E2E_BACKGROUND_THROTTLING ? { CATE_E2E_BACKGROUND_THROTTLING: process.env.CATE_E2E_BACKGROUND_THROTTLING } : {}) } })
    const results: unknown[] = [{ keepCa }]
    const W = 15_000
    const throttle = (on: boolean, guests: boolean) => ctx.app.evaluate(({ BrowserWindow, webContents }, { on, guests }) => {
      BrowserWindow.getAllWindows().forEach((w) => w.webContents.setBackgroundThrottling(on))
      if (guests) webContents.getAllWebContents().filter((w) => w.getType() === 'webview').forEach((w) => w.setBackgroundThrottling(on))
    }, { on, guests })
    try {
      const terms = []
      for (let i = 0; i < 2; i++) {
        const t = await create(ctx.page, 'terminal', { x: 40 + i * 760, y: 40 })
        await waitForPty(ctx.page, t.panelId)
        terms.push(t)
      }
      await ctx.page.waitForTimeout(4000)
      results.push(await measure(ctx, 'D1 2 idle terminals, focused', W))
      let remove = await inject(ctx.page, '<span class="inline-flex animate-spin" style="position:fixed;left:300px;top:60px;z-index:99999"><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></svg></span>')
      results.push(await measure(ctx, 'D2 + one spinner, focused', W))
      await minimize(ctx.app)
      results.push(await measure(ctx, 'D3 spinner, minimized (throttling off: default)', W))
      await showWindow(ctx.app)
      await throttle(true, false)
      await minimize(ctx.app)
      results.push(await measure(ctx, 'D4 spinner, minimized, window throttling on before minimizing', W))
      await showWindow(ctx.app)
      await throttle(false, false)
      await remove()
      remove = await inject(ctx.page, [60, 90, 120, 150].map((y) => SHIMMER('claude: fix the flaky tests', y)).join(''))
      results.push(await measure(ctx, 'D5 4 shimmers, focused', W))
      await remove()
      const pan = await frames(ctx.page, 5000, 'h.setViewport({ x: Math.sin(t*2)*400, y: Math.cos(t*2)*200 })')
      results.push({ label: 'D6 pan 5 s, 2 terminals', frames: pan })
      await ctx.page.evaluate(() => window.__cateE2E!.resetViewport())
      const b = await create(ctx.page, 'browser', { x: 300, y: 520 }, { url: `http://127.0.0.1:${port}/` })
      await waitForBrowserGuest(ctx.page, b.panelId)
      await ctx.page.waitForTimeout(6000)
      results.push(await measure(ctx, 'D7 busy browser page, focused', W))
      const panB = await frames(ctx.page, 5000, 'h.setViewport({ x: Math.sin(t*2)*400, y: Math.cos(t*2)*200 })')
      results.push({ label: 'D8 pan 5 s with busy browser', frames: panB })
      await ctx.page.evaluate(() => window.__cateE2E!.resetViewport())
      await minimize(ctx.app)
      results.push(await measure(ctx, 'D9 busy browser, minimized (default)', W))
      await showWindow(ctx.app)
      await throttle(true, true)
      await minimize(ctx.app)
      results.push(await measure(ctx, 'D10 busy browser, minimized, window+guest throttling on before minimizing', W))
      await showWindow(ctx.app)
      await throttle(false, true)
      await ctx.page.evaluate(() => window.__cateE2E!.propose({ kind: 'removePanels', ids: window.__cateE2E!.panels().filter((p) => p.type === 'browser').map((p) => p.id) }))
      await ctx.page.evaluate((n) => window.__perfE2E!.writeNode(n, 'clear; while :; do ls -la /usr/bin | head -60; sleep 0.03; done\r'), terms[0].nodeId)
      await ctx.page.waitForTimeout(2000)
      results.push(await measure(ctx, 'D11 terminal streaming, focused', W))
      await minimize(ctx.app)
      results.push(await measure(ctx, 'D12 terminal streaming, minimized (default)', W))
      await showWindow(ctx.app)
      await throttle(true, false)
      await minimize(ctx.app)
      results.push(await measure(ctx, 'D13 terminal streaming, minimized, window throttling on before minimizing', W))
      await showWindow(ctx.app)
      await throttle(false, false)
    } finally {
      write(label, results)
      server.close()
      await closeApp(ctx.app, { home: ctx.home })
    }
  })

  // Native (no Playwright/CDP attached, which keeps pages "visible"): CPU,
  // rAF rate and visibility with a spinner while focused, behind Finder,
  // minimized and hidden, then a busy browser page on/off screen and
  // minimized, with and without the page driver's debugger attached.
  // CATE_PERF_THROTTLE=1 needs a temporary local patch: main/windowFactory.ts
  // `backgroundThrottling: process.env.CATE_PERF_THROTTLE === '1'`.
  test('F native hidden window drawing', async () => {
    const throttle = process.env.CATE_PERF_THROTTLE === '1'
    const home = makeHome(), project = makeProject(home)
    const userData = path.join(home, 'ud'), entryDir = path.join(home, 'probe')
    mkdirSync(userData); mkdirSync(entryDir)
    const { version } = JSON.parse(readFileSync(path.join(REPO_ROOT, 'package.json'), 'utf8')) as { version: string }
    writeFileSync(path.join(userData, 'ui-state.json'), JSON.stringify({ telemetryNoticeAcknowledgedVersion: 99, onboardingCompleted: true, whatsNewSeenVersion: version }))
    writeFileSync(path.join(entryDir, 'package.json'), JSON.stringify({ name: 'cate-perf-probe', version, main: 'main.cjs' }))
    const output = path.join(OUT, `F-native-throttle-${throttle ? 'on' : 'off'}${process.env.CATE_PERF_LABEL ? '-' + process.env.CATE_PERF_LABEL : ''}.json`)
    mkdirSync(OUT, { recursive: true })
    const SPIN = '<span class="inline-flex animate-spin" style="position:fixed;left:300px;top:60px;z-index:99999"><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></svg></span>'
    writeFileSync(path.join(entryDir, 'main.cjs'), `
      const {app,BrowserWindow}=require('electron');
      const fs=require('node:fs');
      let started=false;
      const delay=ms=>new Promise(r=>setTimeout(r,ms));
      app.on('browser-window-created',(_e,win)=>{
        if(started)return;started=true;
        win.webContents.once('did-finish-load',()=>run(win).catch(e=>{console.error(e.stack);app.exit(1)}));
      });
      const cpu=()=>Object.fromEntries(['GPU','Tab','Browser'].map(t=>[t,app.getAppMetrics().filter(m=>m.type===t).reduce((n,m)=>n+(m.cpu.cumulativeCPUUsage||0),0)]));
      async function run(win){
        const wc=win.webContents;
        for(let i=0;i<300;i++){if(await wc.executeJavaScript('!!window.__cateE2E?.ready'))break;await delay(100)}
        const workspace=wc.executeJavaScript('window.__cateE2E.addWorkspace(undefined,'+JSON.stringify(${JSON.stringify(project)})+')');
        const trust=setInterval(()=>wc.executeJavaScript("[...document.querySelectorAll('button')].find(e=>e.textContent.startsWith('Trust and open'))?.click()").catch(()=>{}),100);
        await workspace;clearInterval(trust);
        await wc.executeJavaScript('window.__cateE2E.createPanel("canvas")');
        for(let i=0;i<100;i++){if(await wc.executeJavaScript('!!document.querySelector("[data-canvas-container]")'))break;await delay(100)}
        await wc.executeJavaScript('window.__cateE2E.createOnCanvas("terminal",{x:40,y:40})');
        win.setSize(1400,950);app.setActivationPolicy('regular');await app.dock?.show();win.show();app.focus({steal:true});win.focus();
        await delay(4000);
        const results=[];
        const measure=async(label,ms=10000)=>{
          // CPU first with no probe running (a rAF loop itself makes frames),
          // then one second of rAF counting.
          const a=cpu();const t0=Date.now();await delay(ms);const b=cpu();const s=(Date.now()-t0)/1000;
          await wc.executeJavaScript('(()=>{window.__raf=0;window.__on=true;const f=()=>{window.__raf++;if(window.__on)requestAnimationFrame(f)};requestAnimationFrame(f);window.__t0=Date.now()})()');
          await delay(1000);
          const page=await wc.executeJavaScript('(()=>{window.__on=false;return {rafPerSecond:Math.round(window.__raf/((Date.now()-window.__t0)/1000)),visibility:document.visibilityState}})()');
          const pct=k=>+(((b[k]-a[k])/s)*100).toFixed(2);
          results.push({label,throttle:${throttle},cpu:{gpu:pct('GPU'),renderer:pct('Tab'),main:pct('Browser')},page,win:{focused:win.isFocused(),visible:win.isVisible(),minimized:win.isMinimized()}});
          console.log('F',JSON.stringify(results[results.length-1]));
        };
        await measure('F1 no animation, focused');
        await wc.executeJavaScript('(()=>{const d=document.createElement("div");d.id="spin";d.innerHTML=atob("${Buffer.from(SPIN).toString('base64')}");document.body.appendChild(d)})()');
        await measure('F2 spinner, focused');
        require('node:child_process').execFileSync('/usr/bin/open',['-a','Finder']);await delay(1500);
        await measure('F3 spinner, Finder in front (window visible, unfocused)');
        win.minimize();await delay(1500);
        await measure('F4 spinner, minimized');
        win.restore();win.show();app.focus({steal:true});await delay(1500);
        app.hide();await delay(1500);
        await measure('F5 spinner, app hidden (Cmd+H)');
        app.show();win.show();app.focus({steal:true});await delay(1500);
        win.minimize();await delay(1500);
        await wc.executeJavaScript('document.getElementById("spin").remove()');
        await measure('F6 no animation, minimized');
        win.restore();win.show();app.focus({steal:true});await delay(1500);
        // A busy page in a browser panel.
        const http=require('node:http');
        const PAGE='<!doctype html><html><body><canvas id=c width=300 height=150></canvas><ul id=l></ul><script>const l=document.getElementById("l");for(let i=0;i<300;i++)l.appendChild(document.createElement("li"));setInterval(()=>{for(const li of l.children)li.textContent="row "+Math.random().toString(36).slice(2)},100);const g=document.getElementById("c").getContext("2d");let x=0;const f=()=>{g.clearRect(0,0,300,150);g.fillRect((x++%300),50,20,20);requestAnimationFrame(f)};f()</'+'script></body></html>';
        const server=http.createServer((q,r)=>{r.setHeader('content-type','text/html');r.end(PAGE)});
        await new Promise(r=>server.listen(0,'127.0.0.1',r));
        const url='http://127.0.0.1:'+server.address().port+'/';
        await wc.executeJavaScript('window.__cateE2E.createOnCanvas("browser",{x:500,y:300},{url:'+JSON.stringify(url)+'})');
        const {webContents}=require('electron');
        const guests=()=>webContents.getAllWebContents().filter(w=>w.getType()==='webview');
        for(let i=0;i<100&&!guests().length;i++)await delay(100);
        await delay(5000);
        const gcpu=()=>{const pids=new Set(guests().map(w=>w.getOSProcessId()));return app.getAppMetrics().filter(m=>pids.has(m.pid)).reduce((n,m)=>n+(m.cpu.cumulativeCPUUsage||0),0)};
        const measureB=async(label)=>{const a=gcpu();const t0=Date.now();await measure(label);const s=(Date.now()-t0)/1000;results[results.length-1].cpu.guest=+(((gcpu()-a)/s)*100).toFixed(2);try{results[results.length-1].guestPage=await Promise.race([guests()[0].executeJavaScript('new Promise(r=>{let n=0;const t0=Date.now();const f=()=>{n++;if(Date.now()-t0<1000)requestAnimationFrame(f);else r({rafPerSecond:n,visibility:document.visibilityState,debugger:false})};requestAnimationFrame(f);setTimeout(()=>r({rafPerSecond:n,visibility:document.visibilityState,timedOut:true}),1500)})'),delay(2500).then(()=>'no answer')]);results[results.length-1].guestPage.debuggerAttached=guests()[0].debugger.isAttached()}catch(e){results[results.length-1].guestPage=String(e.message)}console.log('F',label,'guest',results[results.length-1].cpu.guest)};
        await measureB('F7 busy browser page, focused');
        await wc.executeJavaScript('window.__cateE2E.setViewport({x:-30000,y:-30000})');await delay(2000);
        await measureB('F8 busy browser panned off-screen (as shipped)');
        guests().forEach(w=>w.setBackgroundThrottling(true));await delay(500);
        await measureB('F9 busy browser off-screen, guest throttling on');
        guests().forEach(w=>w.setBackgroundThrottling(false));
        for(const g of guests()){try{if(!g.debugger.isAttached())g.debugger.attach('1.3');await g.debugger.sendCommand('Page.setWebLifecycleState',{state:'frozen'})}catch(e){console.log('F freeze failed',e.message)}}
        await delay(500);
        await measureB('F9b busy browser off-screen, page frozen (CDP lifecycle)');
        for(const g of guests()){try{await g.debugger.sendCommand('Page.setWebLifecycleState',{state:'active'})}catch{}}
        await wc.executeJavaScript('window.__cateE2E.resetViewport()');await delay(1500);
        win.minimize();await delay(1500);
        await measureB('F10 busy browser, window minimized (guest as shipped)');
        win.restore();win.show();app.focus({steal:true});await delay(1500);
        guests().forEach(w=>w.setBackgroundThrottling(true));await delay(500);
        win.minimize();await delay(1500);
        await measureB('F11 busy browser, window minimized, guest throttling on');
        win.restore();win.show();app.focus({steal:true});await delay(1500);
        for(const g of guests()){try{g.debugger.detach()}catch{}}
        await delay(500);
        win.minimize();await delay(1500);
        await measureB('F12 busy browser, window minimized, guest throttling on, debugger detached');
        win.restore();win.show();app.focus({steal:true});await delay(1500);
        await wc.executeJavaScript('window.__cateE2E.setViewport({x:-30000,y:-30000})');await delay(2000);
        await measureB('F13 busy browser off-screen, debugger detached');
        for(const g of guests()){try{g.debugger.attach('1.3');await g.debugger.sendCommand('Page.setWebLifecycleState',{state:'frozen'});g.debugger.detach()}catch(e){console.log('F freeze failed',e.message)}}
        await delay(500);
        await measureB('F14 busy browser off-screen, frozen then debugger detached');
        server.close();
        fs.writeFileSync(${JSON.stringify(output)},JSON.stringify(results,null,2));
        app.exit(0);
      }
      require(${JSON.stringify(path.join(REPO_ROOT, 'dist/main/shell.js'))});
    `)
    const executable = require('electron') as unknown as string
    const child = spawn(executable, [entryDir], {
      cwd: REPO_ROOT,
      env: { ...process.env, HOME: home, NODE_ENV: 'production', CATE_E2E: '1', CATE_E2E_BACKGROUND_THROTTLING: '1', CATE_E2E_USER_DATA: userData, CATE_RUNTIME_BUNDLE: path.join(REPO_ROOT, 'dist-runtime', 'runtime.cjs'), CATE_RUNTIME_NODE: process.execPath, CATE_PERF_THROTTLE: throttle ? '1' : '' },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let logs = ''
    child.stdout.on('data', (d) => { const t = String(d); logs += t; if (t.includes('F ')) console.log(t.trim()) })
    child.stderr.on('data', (d) => { logs += String(d) })
    const watchdog = setTimeout(() => child.kill('SIGKILL'), 4 * 60_000)
    try {
      const code = await new Promise<number | null>((resolve, reject) => { child.once('exit', resolve); child.once('error', reject) })
      if (code !== 0) throw new Error(logs.slice(-3000))
    } finally {
      clearTimeout(watchdog)
      if (child.exitCode === null) child.kill('SIGKILL')
      stopRuntimes(home)
    }
  })
  test('I native hidden browser control', async () => {
    const throttle = process.env.CATE_PERF_THROTTLE === '1'
    const home = makeHome(), project = makeProject(home)
    const userData = path.join(home, 'ud'), entryDir = path.join(home, 'probe')
    mkdirSync(userData); mkdirSync(entryDir)
    const { version } = JSON.parse(readFileSync(path.join(REPO_ROOT, 'package.json'), 'utf8')) as { version: string }
    writeFileSync(path.join(userData, 'ui-state.json'), JSON.stringify({ telemetryNoticeAcknowledgedVersion: 99, onboardingCompleted: true, whatsNewSeenVersion: version }))
    writeFileSync(path.join(entryDir, 'package.json'), JSON.stringify({ name: 'cate-perf-probe', version, main: 'main.cjs' }))
    const output = path.join(OUT, `I-hidden-browser-control${process.env.CATE_PERF_LABEL ? '-' + process.env.CATE_PERF_LABEL : ''}.json`)
    mkdirSync(OUT, { recursive: true })
    const SPIN = '<span class="inline-flex animate-spin" style="position:fixed;left:300px;top:60px;z-index:99999"><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></svg></span>'
    writeFileSync(path.join(entryDir, 'main.cjs'), `
      const {app,BrowserWindow}=require('electron');
      const fs=require('node:fs');
      let started=false;
      const delay=ms=>new Promise(r=>setTimeout(r,ms));
      app.on('browser-window-created',(_e,win)=>{
        if(started)return;started=true;
        win.webContents.once('did-finish-load',()=>run(win).catch(e=>{console.error(e.stack);app.exit(1)}));
      });
      const cpu=()=>Object.fromEntries(['GPU','Tab','Browser'].map(t=>[t,app.getAppMetrics().filter(m=>m.type===t).reduce((n,m)=>n+(m.cpu.cumulativeCPUUsage||0),0)]));
      async function run(win){
        const wc=win.webContents;
        for(let i=0;i<300;i++){if(await wc.executeJavaScript('!!window.__cateE2E?.ready'))break;await delay(100)}
        const workspace=wc.executeJavaScript('window.__cateE2E.addWorkspace(undefined,'+JSON.stringify(${JSON.stringify(project)})+')');
        const trust=setInterval(()=>wc.executeJavaScript("[...document.querySelectorAll('button')].find(e=>e.textContent.startsWith('Trust and open'))?.click()").catch(()=>{}),100);
        await workspace;clearInterval(trust);
        await wc.executeJavaScript('window.__cateE2E.createPanel("canvas")');
        for(let i=0;i<100;i++){if(await wc.executeJavaScript('!!document.querySelector("[data-canvas-container]")'))break;await delay(100)}
        await wc.executeJavaScript('window.__cateE2E.createOnCanvas("terminal",{x:40,y:40})');
        win.setSize(1400,950);app.setActivationPolicy('regular');await app.dock?.show();win.show();app.focus({steal:true});win.focus();
        await delay(3000);
        const http=require('node:http');
        const PAGE='<!doctype html><html><head><title>Hidden control</title></head><body><canvas id=c width=200 height=60></canvas><form id=f><label for=name>Name</label><input id=name aria-label="Name"></form><button id=go>Go</button><p id=out>none</p><script>document.getElementById("go").onclick=()=>{document.getElementById("out").textContent="clicked:"+document.getElementById("name").value};document.getElementById("f").onsubmit=e=>{e.preventDefault();document.getElementById("out").textContent="submitted:"+document.getElementById("name").value};const g=document.getElementById("c").getContext("2d");let x=0;const f=()=>{g.clearRect(0,0,200,60);g.fillRect(x++%200,20,20,20);requestAnimationFrame(f)};f()</'+'script></body></html>';
        const server=http.createServer((q,r)=>{r.setHeader('content-type','text/html');r.end(PAGE)});
        await new Promise(r=>server.listen(0,'127.0.0.1',r));
        const url='http://127.0.0.1:'+server.address().port+'/';
        await wc.executeJavaScript('window.__cateE2E.createOnCanvas("browser",{x:500,y:300},{url:'+JSON.stringify(url)+'})');
        const {webContents}=require('electron');
        const guests=()=>webContents.getAllWebContents().filter(w=>w.getType()==='webview');
        for(let i=0;i<100&&!guests().length;i++)await delay(100);
        await delay(4000);
        const panelId=await wc.executeJavaScript('document.querySelector("[data-browser-surface]").getAttribute("data-browser-surface")');
        const results=[];
        const gcpu=()=>{const pids=new Set(guests().map(w=>w.getOSProcessId()));return app.getAppMetrics().filter(m=>pids.has(m.pid)).reduce((n,m)=>n+(m.cpu.cumulativeCPUUsage||0),0)};
        const vis=async(label)=>{const a=gcpu();const t0=Date.now();await delay(5000);const cpu=+(((gcpu()-a)/((Date.now()-t0)/1000))*100).toFixed(2);const g=guests()[0];const v=await Promise.race([g.executeJavaScript('new Promise(r=>{let n=0;const t0=Date.now();const f=()=>{n++;if(Date.now()-t0<1000)requestAnimationFrame(f);else r(n)};requestAnimationFrame(f);setTimeout(()=>r(n),1200)}).then(n=>({raf:n,visibility:document.visibilityState}))'),delay(4000).then(()=>({raf:0,visibility:'no answer (timers throttled)'}))]);results.push({label,guestCpu:cpu,...v});console.log('I',label,JSON.stringify({guestCpu:cpu,...v}))};
        let tabId;
        const call=async(method,args={})=>wc.executeJavaScript('window.__cateE2E.call("api","call",'+JSON.stringify({method:'cate.browser.'+method,args:{panelId,...(tabId&&method!=='selectTab'?{tabId}:{}),...args}})+').then(r=>r,e=>({ok:false,error:String(e&&e.message||e)}))');
        const sel=await call('selectTab');tabId=sel.tabId;
        const flow=async(label)=>{
          const steps={};const t0=Date.now();
          try{
            const obs=await call('getAXState',{disableDiffing:true,screenshot:true});
            steps.screenshot=obs.screenshot?obs.screenshot.width+'x'+obs.screenshot.height:('error '+(obs.screenshotError||obs.error));
            const id=n=>obs.elements.find(e=>e.name===n&&e.role!=='LabelText'&&e.role!=='StaticText')?.id;
            const fill=await call('setValue',{observationId:obs.observationId,target:id('Name'),value:'agent'});steps.fill=fill.ok===false?fill.error:'ok';
            const click=await call('click',{observationId:obs.observationId,target:id('Go')});steps.click=click.ok===false?click.error:'ok';
            const a1=await call('getAXState',{disableDiffing:true});steps.afterClick=/clicked:agent/.test(a1.state)?'ok':'missing';
            const c2=await call('click',{observationId:a1.observationId,target:a1.elements.find(e=>e.name==='Name'&&e.role!=='LabelText'&&e.role!=='StaticText')?.id});steps.focusField=c2.ok===false?c2.error:'ok';
            const enter=await call('pressKey',{observationId:a1.observationId,key:'Enter'});steps.enter=enter.ok===false?enter.error:'ok';
            const a2=await call('getAXState',{disableDiffing:true});steps.afterEnter=/submitted:agent/.test(a2.state)?'ok':'missing';
          }catch(e){steps.error=String(e.message)}
          steps.ms=Date.now()-t0;results.push({label,flow:steps});console.log('I',label,JSON.stringify(steps));
        };
        const park=async()=>{await wc.executeJavaScript('window.__cateE2E.setViewport({x:-30000,y:-30000})');await delay(2000)};
        const unpark=async()=>{await wc.executeJavaScript('window.__cateE2E.resetViewport()');await delay(1500)};
        const minimize=async()=>{win.minimize();await delay(1500)};
        const restore=async()=>{win.restore();win.show();app.focus({steal:true});await delay(1500)};
        await vis('I1 page on screen, no agent');
        await park();await vis('I2 page parked off-screen, no agent');
        await unpark();await minimize();await vis('I3 page on screen, window minimized, no agent');await restore();
        await park();
        await flow('I4 agent flow on the parked page');
        await vis('I5 parked page right after the agent');
        await minimize();
        await flow('I6 agent flow with the window minimized (page parked)');
        await restore();await unpark();await minimize();
        await flow('I7 agent flow with the window minimized (page on screen)');
        await restore();await park();
        await delay(${process.env.CATE_PERF_IDLE_MS ?? 125_000});
        await vis('I8 parked page after the agent was idle');
        await flow('I9 agent flow on the parked page after idling');
        await unpark();await flow('I10 agent flow on screen');
        server.close();
        fs.writeFileSync(${JSON.stringify(output)},JSON.stringify(results,null,2));
        app.exit(0);
      }
      require(${JSON.stringify(path.join(REPO_ROOT, 'dist/main/shell.js'))});
    `)
    const executable = require('electron') as unknown as string
    const child = spawn(executable, [entryDir], {
      cwd: REPO_ROOT,
      env: { ...process.env, HOME: home, NODE_ENV: 'production', CATE_E2E: '1', CATE_E2E_BACKGROUND_THROTTLING: '1', CATE_E2E_USER_DATA: userData, CATE_RUNTIME_BUNDLE: path.join(REPO_ROOT, 'dist-runtime', 'runtime.cjs'), CATE_RUNTIME_NODE: process.execPath, CATE_PERF_THROTTLE: throttle ? '1' : '' },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let logs = ''
    child.stdout.on('data', (d) => { const t = String(d); logs += t; if (t.includes('I ')) console.log(t.trim()) })
    child.stderr.on('data', (d) => { logs += String(d) })
    const watchdog = setTimeout(() => child.kill('SIGKILL'), 9 * 60_000)
    try {
      const code = await new Promise<number | null>((resolve, reject) => { child.once('exit', resolve); child.once('error', reject) })
      if (code !== 0) throw new Error(logs.slice(-3000))
    } finally {
      clearTimeout(watchdog)
      if (child.exitCode === null) child.kill('SIGKILL')
      stopRuntimes(home)
    }
  })
  // G: the runtime's agent transcript reading (audit S9). A Claude Code
  // stand-in runs Cate's installed hooks with a transcript_path it grows
  // itself: SESSION <id> <bytes> seeds a transcript and starts a session,
  // TURN <ms> <lines/s> <toolEveryMs> runs a turn that appends records and
  // fires PreToolUse/PostToolUse. The desktop UI opens no conversation
  // channel (only the iOS core does), so phases run with and without one
  // opened from the renderer.
  test('G agent transcript polling', async () => {
    const ctx = await launch()
    const { home } = ctx
    const results: unknown[] = []
    const transcripts = path.join(home, 'transcripts')
    mkdirSync(transcripts, { recursive: true })
    mkdirSync(path.join(home, 'bin'), { recursive: true })
    const binary = path.join(home, 'bin', 'claude')
    symlinkSync(process.execPath, binary)
    const fake = path.join(home, 'bin', 'fake-claude-g.cjs')
    writeFileSync(fake, `
const fs = require('node:fs'); const path = require('node:path'); const { spawn } = require('node:child_process')
let hooks = {}
try { hooks = JSON.parse(fs.readFileSync(path.join(process.cwd(), '.claude', 'settings.local.json'), 'utf8')).hooks ?? {} } catch {}
const dir = ${JSON.stringify(transcripts)}
let session = 'g-boot'; let transcript = path.join(dir, session + '.jsonl'); let n = 0
const run = (event, extra = {}) => {
  for (const command of (hooks[event] ?? []).flatMap((g) => g.hooks ?? []).map((h) => h.command).filter((c) => typeof c === 'string')) {
    const child = spawn(command, { shell: true, stdio: ['pipe', 'ignore', 'ignore'] })
    child.stdin.end(JSON.stringify({ hook_event_name: event, session_id: session, cwd: process.cwd(), transcript_path: transcript, ...extra }))
  }
}
const record = () => {
  n++; const timestamp = new Date().toISOString(); const k = n % 3
  if (k === 0) return { type: 'assistant', sessionId: session, timestamp, message: { id: 'msg_' + n, role: 'assistant', content: [{ type: 'text', text: 'Reply ' + n + ' ' + 'lorem ipsum dolor '.repeat(20) }], usage: { input_tokens: 10, output_tokens: 20 } } }
  if (k === 1) return { type: 'assistant', sessionId: session, timestamp, message: { id: 'msg_' + n, role: 'assistant', content: [{ type: 'tool_use', id: 'tu_' + n, name: 'Read', input: { file_path: '/src/file' + n + '.ts' } }] } }
  return { type: 'user', sessionId: session, timestamp, message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'tu_' + (n - 1), content: 'const x = 1;\\n'.repeat(110) }] } }
}
const line = (r) => JSON.stringify(r) + '\\n'
const seed = (bytes) => {
  const parts = [line({ type: 'ai-title', aiTitle: 'Perf audit G', sessionId: session }), line({ type: 'user', sessionId: session, timestamp: new Date().toISOString(), message: { role: 'user', content: 'start' } })]
  let size = parts[0].length + parts[1].length
  while (size < bytes) { const l = line(record()); parts.push(l); size += l.length }
  fs.writeFileSync(transcript, parts.join(''))
}
const commands = {
  SESSION(id, bytes) { session = id; transcript = path.join(dir, id + '.jsonl'); seed(Number(bytes)); run('SessionStart'); console.log('FAKE_SESSION ' + id + ' ' + fs.statSync(transcript).size) },
  TURN(ms, rate, toolMs) {
    run('UserPromptSubmit', { prompt: 'go' })
    fs.appendFileSync(transcript, line({ type: 'user', sessionId: session, timestamp: new Date().toISOString(), message: { role: 'user', content: 'go' } }))
    const append = setInterval(() => fs.appendFileSync(transcript, line(record())), 1000 / Number(rate))
    const tools = setInterval(() => { run('PreToolUse', { tool_name: 'Read', tool_input: { file_path: '/src/a.ts' } }); setTimeout(() => run('PostToolUse', { tool_name: 'Read', tool_input: { file_path: '/src/a.ts' }, tool_response: {} }), 300) }, Number(toolMs))
    setTimeout(() => { clearInterval(append); clearInterval(tools); fs.appendFileSync(transcript, line({ type: 'assistant', sessionId: session, timestamp: new Date().toISOString(), message: { id: 'final', content: [{ type: 'text', text: 'done' }] } })); run('Stop'); console.log('FAKE_TURN_DONE') }, Number(ms))
  },
}
commands.SESSION('g-boot', 4096)
console.log('FAKE_CLAUDE_READY hooks=' + (Object.keys(hooks).length > 0))
let buffer = ''
process.stdin.setEncoding('utf8')
process.stdin.on('data', (chunk) => {
  buffer += chunk
  for (let end = buffer.search(/[\\r\\n]/); end >= 0; end = buffer.search(/[\\r\\n]/)) {
    const [cmd, ...args] = buffer.slice(0, end).trim().split(/\\s+/); buffer = buffer.slice(end + 1)
    commands[cmd]?.(...args)
  }
})
`)
    const say = (terminal: string, text: string) => ctx.page.evaluate(({ id, data }) => window.__cateE2E!.writeTerminal(id, data), { id: terminal, data: `${text}\r` })
    const watcher = {
      open: (panelId: string) => ctx.page.evaluate(async (panelId) => {
        const w = window as unknown as { __gSub?: { onEvent(l: (e: unknown) => void): void; cancel(): void }; __gEvents?: unknown[] }
        w.__gEvents = []
        w.__gSub = await window.__cateE2E!.call('agents', 'conversation', { panelId }) as typeof w.__gSub
        w.__gSub!.onEvent((e) => w.__gEvents!.push(e))
      }, panelId),
      events: () => ctx.page.evaluate(() => {
        const w = window as unknown as { __gEvents?: Array<{ kind: string; snapshot?: { status: string | null; messages: unknown[] }; change?: { status?: string; messages?: unknown[] } }> }
        const events = w.__gEvents ?? []
        w.__gEvents = []
        const statuses = events.flatMap((e) => e.snapshot ? [e.snapshot.status] : e.change?.status !== undefined ? [e.change.status] : [])
        return { events: events.length, snapshots: events.filter((e) => e.kind === 'snapshot').length, statuses, messagesInSnapshot: events.find((e) => e.snapshot)?.snapshot?.messages.length ?? null }
      }),
      close: () => ctx.page.evaluate(() => (window as unknown as { __gSub?: { cancel(): void } }).__gSub?.cancel()),
    }
    try {
      await ctx.page.evaluate(() => window.__cateE2E!.call('settings', 'set', { key: 'agentHookInjection', value: { 'claude-code': 'on' } }))
      const terminal = (await seedOnCanvas(ctx.page, 'terminal', { x: 80, y: 80 })).panelId
      await expectTerminalText(ctx.page, terminal, /\S/)
      await new Promise((r) => setTimeout(r, 3000))
      results.push(await measure(ctx, 'G0 terminal, no agent', 15_000))

      await say(terminal, `${binary} ${fake}`)
      await expectTerminalText(ctx.page, terminal, 'FAKE_CLAUDE_READY hooks=true', { timeout: 30_000 })
      await new Promise((r) => setTimeout(r, 4000))
      results.push(await measure(ctx, 'G1 agent present, idle, no conversation channel', 15_000))
      await watcher.open(terminal)
      await new Promise((r) => setTimeout(r, 2000))
      results.push({ ...(await measure(ctx, 'G2 agent present, idle, conversation channel open', 15_000)), channel: await watcher.events() })

      const turn = async (label: string, bytes: number) => {
        const id = `g-${label.split(' ')[0]}`
        await say(terminal, `SESSION ${id} ${bytes}`)
        await expectTerminalText(ctx.page, terminal, `FAKE_SESSION ${id}`, { timeout: 30_000 })
        results.push({ ...(await measure(ctx, `${label}: new session, first read`, 4000)), channel: await watcher.events() })
        await say(terminal, 'TURN 16000 4 2000')
        await new Promise((r) => setTimeout(r, 500))
        results.push({ ...(await measure(ctx, `${label}: turn, 4 records/s, tool hooks every 2 s`, 14_000)), channel: await watcher.events() })
        await expectTerminalText(ctx.page, terminal, 'FAKE_TURN_DONE', { timeout: 20_000 })
        await new Promise((r) => setTimeout(r, 3000))
      }
      await turn('G3 100KB, channel', 100_000)
      await turn('G4 2MB, channel', 2_000_000)
      await turn('G5 10MB, channel', 10_000_000)
      await watcher.close()
      await turn('G6 10MB, no channel', 10_000_000)
      await turn('G7 100KB, no channel', 100_000)
      results.push(await measure(ctx, 'G8 agent idle after turns, no channel', 15_000))
      write('G-transcripts', results)
    } finally {
      await closeApp(ctx.app, { home })
    }
  })
})
