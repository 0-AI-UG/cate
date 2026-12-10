// Opt-in A/B profile for the 2026-12-06 Electron changes (code cache scheme,
// transports in a utility process, WebGL context cap, renderer TypeScript
// diagnostics, spellcheck). One app build per run, chosen with
// CATE_E2E_APP_PATH (`.` or a copied baseline such as `.perf-baseline`).
//
//   CATE_ELECTRON_PERF=1 CATE_E2E_APP_PATH=.perf-baseline CATE_PERF_LABEL=baseline \
//     npx playwright test e2e/electron-perf-2026-12-06.spec.ts --workers=1
//
// Writes JSON to output/electron-perf/<label>.json. Report:
// docs/performance/electron-vscode-patterns-2026-12-06.md

import { test } from '@playwright/test'
import type { ElectronApplication, Page } from 'playwright'
import { mkdirSync, writeFileSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import path from 'node:path'
import { closeApp, launchApp, makeHome, makeProject, REPO_ROOT } from './fixtures/electron-app'
import { create, installPerfHelpers, waitForPty } from './fixtures/perf-helpers'

const ENABLED = process.env.CATE_ELECTRON_PERF === '1'
const LABEL = process.env.CATE_PERF_LABEL ?? 'run'

type Metrics = Record<string, number>

// One CDP session per page, enabled as soon as the window exists, so the
// counters include startup.
const sessions = new WeakMap<Page, import('playwright').CDPSession>()
async function startCdp(page: Page): Promise<void> {
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('Performance.enable')
  sessions.set(page, cdp)
}
async function cdpMetrics(page: Page): Promise<Metrics> {
  const cdp = sessions.get(page)!
  const { metrics } = await cdp.send('Performance.getMetrics') as { metrics: { name: string; value: number }[] }
  return Object.fromEntries(metrics.map((m) => [m.name, m.value]))
}

async function processes(app: ElectronApplication) {
  return app.evaluate(({ app, BrowserWindow }) => {
    const rendererPid = BrowserWindow.getAllWindows()[0]?.webContents.getOSProcessId()
    return app.getAppMetrics().map((m) => ({
      type: m.type, name: m.name ?? '', pid: m.pid, main: m.pid === rendererPid,
      cpuSeconds: m.cpu.cumulativeCPUUsage ?? 0, workingSetKiB: m.memory.workingSetSize,
    }))
  })
}

async function processDelta(app: ElectronApplication, ms: number) {
  const before = await processes(app)
  await new Promise((r) => setTimeout(r, ms))
  const after = await processes(app)
  const pick = (list: typeof before, f: (p: (typeof before)[number]) => boolean) => list.filter(f)
  const sum = (list: typeof before, k: 'cpuSeconds' | 'workingSetKiB') => list.reduce((n, p) => n + p[k], 0)
  const groups = {
    browser: (p: (typeof before)[number]) => p.type === 'Browser',
    renderer: (p: (typeof before)[number]) => p.main,
    gpu: (p: (typeof before)[number]) => p.type === 'GPU',
    utility: (p: (typeof before)[number]) => p.type === 'Utility',
    all: () => true,
  }
  return Object.fromEntries(Object.entries(groups).map(([k, f]) => [k, {
    cpuSeconds: +(sum(pick(after, f), 'cpuSeconds') - sum(pick(before, f), 'cpuSeconds')).toFixed(3),
    workingSetMiB: +(sum(pick(after, f), 'workingSetKiB') / 1024).toFixed(1),
  }]))
}

/** Wall time and V8 compile/script time to mount a panel of `type`. */
async function timedMount(page: Page, type: string, origin: { x: number; y: number }, options: Record<string, unknown>, ready: string) {
  const before = await cdpMetrics(page)
  const t0 = Date.now()
  const { nodeId, panelId } = await create(page, type, origin, options)
  await page.waitForFunction(({ nodeId, ready }) => !!document.querySelector(`[data-node-id="${nodeId}"] ${ready}`), { nodeId, ready }, { timeout: 30_000 })
  const wallMs = Date.now() - t0
  const after = await cdpMetrics(page)
  return {
    nodeId, panelId, wallMs,
    v8CompileMs: +((after.V8CompileDuration - before.V8CompileDuration) * 1000).toFixed(1),
    scriptMs: +((after.ScriptDuration - before.ScriptDuration) * 1000).toFixed(1),
  }
}

const TS_SOURCE = "import { nothing } from './does-not-exist'\nexport const y: number = nothing\n" + Array.from({ length: 1500 }, (_, i) =>
  `export function f${i}(a: number, b: string): string {\n  const x = a * ${i} + b.length\n  return String(x) + b\n}\n`).join('')

function writeResult(name: string, data: unknown) {
  const dir = path.join(REPO_ROOT, 'output', 'electron-perf')
  mkdirSync(dir, { recursive: true })
  writeFileSync(path.join(dir, `${LABEL}-${name}.json`), JSON.stringify(data, null, 2))
  console.log(`[electron-perf] ${LABEL} ${name}`, JSON.stringify(data))
}

test.describe('electron perf A/B (opt-in)', () => {
  test.skip(!ENABLED, 'set CATE_ELECTRON_PERF=1')
  test.setTimeout(10 * 60_000)

  test('startup, compile, renderer diagnostics, spellcheck, main stall', async () => {
    const home = makeHome()
    const project = makeProject(home, { files: { 'src/big.ts': TS_SOURCE } })
    const userDataDir = path.join(home, 'ud-perf')
    const runs: unknown[] = []
    for (const launch of ['cold', 'warm'] as const) {
      const t0 = Date.now()
      const { electronApp, mainWindow } = await launchApp({ home, userDataDir, workspace: project, domTerminals: launch === 'warm', onWindow: startCdp })
      const launchMs = Date.now() - t0
      try {
        await installPerfHelpers(mainWindow)
        const workerWarnings: string[] = []
        mainWindow.on('console', (m) => { if (/web ?worker/i.test(m.text())) workerWarnings.push(m.text().slice(0, 120)) })
        mainWindow.on('pageerror', (e) => { if (/worker/i.test(e.message)) workerWarnings.push(e.message.slice(0, 120)) })
        const startup = await cdpMetrics(mainWindow)
        const editor = await timedMount(mainWindow, 'editor', { x: 40, y: 40 }, { filePath: path.join(project, 'src/big.ts') }, '.monaco-editor .view-line')
        const afterEditor = await processDelta(electronApp, 10_000)
        const terminal = await timedMount(mainWindow, 'terminal', { x: 900, y: 40 }, {}, '.xterm')
        await waitForPty(mainWindow, terminal.panelId)
        const run: Record<string, unknown> = {
          launch, launchMs,
          startupV8CompileMs: +(startup.V8CompileDuration * 1000).toFixed(1),
          startupScriptMs: +(startup.ScriptDuration * 1000).toFixed(1),
          editor, terminal, afterEditor10s: afterEditor,
          // Semantic diagnostics mark the unresolved import; syntax-only checking cannot.
          workerScripts: await mainWindow.evaluate(() => performance.getEntriesByType('resource').map((e) => e.name).filter((n) => /worker/i.test(n)).map((n) => n.slice(0, 80))),
          workerWarnings,
          squiggles: await mainWindow.evaluate(({ nodeId }) => document.querySelectorAll(`[data-node-id="${nodeId}"] .squiggly-error`).length, { nodeId: editor.nodeId }),
        }
        if (launch === 'warm') {
          run.footprints = await footprints(electronApp)
          run.spellcheck = await typingCost(electronApp, mainWindow)
          run.mainStall = await mainStall(electronApp, mainWindow, terminal.nodeId)
          run.throughput = await throughput(mainWindow, terminal.nodeId)
        }
        runs.push(run)
      } finally {
        await closeApp(electronApp, { home, keepRuntimes: launch === "cold" })
      }
    }
    writeResult('session', runs)
  })

  test('webgl terminals under pan', async () => {
    const { electronApp, mainWindow } = await launchApp({ onWindow: startCdp })
    try {
      // Painted frames need a visible window; showInactive never takes focus.
      await electronApp.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.showInactive())
      await installPerfHelpers(mainWindow)
      const nodes: string[] = []
      for (let i = 0; i < 16; i++) {
        const { nodeId, panelId } = await create(mainWindow, 'terminal', { x: 40 + (i % 4) * 620, y: 40 + Math.floor(i / 4) * 420 })
        await waitForPty(mainWindow, panelId)
        nodes.push(nodeId)
      }
      await mainWindow.evaluate(() => (window.__cateE2E as unknown as { setZoom(z: number): void }).setZoom(0.45))
      await mainWindow.waitForTimeout(3000)
      for (const nodeId of nodes) {
        await mainWindow.evaluate(({ nodeId }) => window.__perfE2E!.writeNode(nodeId, 'while :; do date; ls -la /usr/bin | head -40; sleep 0.03; done\r'), { nodeId })
      }
      const webgl = await mainWindow.evaluate(() => [...document.querySelectorAll('.xterm canvas')].filter((c) => {
        try { return !!((c as HTMLCanvasElement).getContext('webgl2')) } catch { return false }
      }).length)
      const frames = await mainWindow.evaluate(async () => {
        const hooks = window.__cateE2E!
        const times: number[] = []
        let last = performance.now()
        const start = last
        await new Promise<void>((resolve) => {
          const step = (now: number) => {
            times.push(now - last); last = now
            const t = (now - start) / 1000
            hooks.setViewport({ x: Math.sin(t * 2) * 300, y: Math.cos(t * 2) * 150 })
            if (now - start < 4000) requestAnimationFrame(step); else resolve()
          }
          requestAnimationFrame(step)
        })
        const sorted = [...times].sort((a, b) => a - b)
        const q = (p: number) => +sorted[Math.min(sorted.length - 1, Math.floor(p * sorted.length))].toFixed(1)
        return { frames: times.length, p50: q(0.5), p95: q(0.95), max: +sorted[sorted.length - 1].toFixed(1) }
      })
      const resources = await processDelta(electronApp, 2000)
      writeResult('webgl', { webglCanvases: webgl, frames, resources })
    } finally {
      await closeApp(electronApp)
    }
  })
})

/** macOS physical footprint (MiB) of every app process, by type and name. */
async function footprints(app: ElectronApplication) {
  if (process.platform !== 'darwin') return []
  const list = await processes(app)
  return list.map((p) => {
    let mib: number | null = null
    try {
      const out = execFileSync('footprint', ['-f', 'bytes', '-p', String(p.pid)], { encoding: 'utf8' })
      const m = /phys_footprint:\s*(\d+)/.exec(out)
      if (m) mib = +(Number(m[1]) / 1048576).toFixed(1)
    } catch { /* gone */ }
    return { type: p.type, name: p.name, main: p.main, footprintMiB: mib }
  })
}

/** Types into a plain textarea; reports CPU per process group. */
async function typingCost(app: ElectronApplication, page: Page) {
  await page.evaluate(() => {
    const ta = document.createElement('textarea')
    ta.id = '__perf_textarea'
    ta.style.cssText = 'position:fixed;left:10px;bottom:10px;width:400px;height:120px;z-index:99999'
    document.body.appendChild(ta)
    ta.focus()
  })
  const before = await processes(app)
  const t0 = Date.now()
  await page.keyboard.type('teh quikc brwon fox jumsp ovre the lazzy dgo '.repeat(30), { delay: 0 })
  await page.waitForTimeout(1500)
  const after = await processes(app)
  await page.evaluate(() => document.getElementById('__perf_textarea')?.remove())
  const cpu = (f: (p: (typeof before)[number]) => boolean) => +(after.filter(f).reduce((n, p) => n + p.cpuSeconds, 0) - before.filter(f).reduce((n, p) => n + p.cpuSeconds, 0)).toFixed(3)
  return { ms: Date.now() - t0, browserCpu: cpu((p) => p.type === 'Browser'), rendererCpu: cpu((p) => p.main), utilityCpu: cpu((p) => p.type === 'Utility'), allCpu: cpu(() => true) }
}

/** Blocks Electron main for 1 s while a terminal prints every 10 ms; reports
 *  the longest gap between visible updates in the renderer. */
async function mainStall(app: ElectronApplication, page: Page, nodeId: string) {
  await page.evaluate(({ nodeId }) => window.__perfE2E!.writeNode(nodeId, 'clear; i=0; while [ $i -lt 600 ]; do echo T$i; i=$((i+1)); sleep 0.01; done\r'), { nodeId })
  await page.evaluate(({ nodeId }) => {
    const w = window as unknown as { __stall?: { at: number; n: number }[] }
    w.__stall = []
    let lastN = -1
    const tick = () => {
      const rows = document.querySelector(`[data-node-id="${nodeId}"] .xterm-rows`)?.textContent ?? ''
      const m = [...rows.matchAll(/T(\d+)/g)]
      const n = m.length ? Number(m[m.length - 1][1]) : -1
      if (n !== lastN) { lastN = n; w.__stall!.push({ at: performance.now(), n }) }
      if (n < 599) requestAnimationFrame(tick)
    }
    requestAnimationFrame(tick)
  }, { nodeId })
  await page.waitForTimeout(1500)
  const blockStart = await page.evaluate(() => performance.now())
  await app.evaluate(() => { const end = Date.now() + 1000; while (Date.now() < end) { /* block main */ } })
  await page.waitForTimeout(3000)
  const samples = await page.evaluate(() => (window as unknown as { __stall: { at: number; n: number }[] }).__stall)
  const window_ = samples.filter((s) => s.at >= blockStart - 200 && s.at <= blockStart + 2000)
  let maxGap = 0
  for (let i = 1; i < window_.length; i++) maxGap = Math.max(maxGap, window_[i].at - window_[i - 1].at)
  return { maxGapMs: +maxGap.toFixed(1), updatesInWindow: window_.length }
}

/** Time for the renderer to show the end marker of ~16 MB of output. */
async function throughput(page: Page, nodeId: string) {
  const t0 = Date.now()
  await page.evaluate(({ nodeId }) => window.__perfE2E!.writeNode(nodeId, 'clear; head -c 12000000 /dev/zero | base64; echo DONE_$((6*7))\r'), { nodeId })
  await page.waitForFunction(({ nodeId }) => (document.querySelector(`[data-node-id="${nodeId}"] .xterm-rows`)?.textContent ?? '').includes('DONE_42'), { nodeId }, { timeout: 180_000, polling: 50 })
  return { ms: Date.now() - t0 }
}
