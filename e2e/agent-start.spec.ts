// Starting agents end to end: a terminal runs `cate agent start ...`, which
// starts a terminal next to it running a stand-in `codex` (src/test/fakeAgent.cjs)
// that reports through the hooks Cate installs. What each command does is
// covered without Electron in src/runtime/daemon/daemon.agents.test.ts.

import { test, expect } from '@playwright/test'
import type { ElectronApplication, Page } from 'playwright'
import { existsSync, realpathSync } from 'node:fs'
import path from 'node:path'
import { closeApp, expectTerminalText, makeHome, makeProject, seedOnCanvas } from './fixtures/electron-app'
import { layout } from './fixtures/canvas-helpers'
import { launchWithRuntime, stopRuntimeGracefully } from './fixtures/runtime-install'
import { cate, runInTerminal } from './fixtures/cate-terminal'
import { installFakeAgents, type FakeAgents } from '../src/test/fakeAgents'

let app: ElectronApplication
let page: Page
let home = ''
let root = ''
let userDataDir = ''
let agents: FakeAgents
let control = ''

interface Started { panelId: string; agentId: string }

async function launch(): Promise<void> {
  ;({ electronApp: app, mainWindow: page } = await launchWithRuntime({
    home,
    userDataDir,
    workspace: root,
    env: {
      // The runtime is started by the shell: its terminals see this PATH.
      CATE_E2E_PATH_PREPEND: agents.bin,
      PATH: `${agents.bin}${path.delimiter}${process.env.PATH ?? ''}`,
    },
  }))
}

/** `cate agent start`, given the call's own budget. */
async function start(prompt: string, ...flags: string[]): Promise<Started> {
  const { code, output } = await runInTerminal(page, control, cate('agent', '--json', 'start', '--agent', 'codex', ...flags, '--', prompt), 90_000)
  expect(code, output).toBe(0)
  return JSON.parse(output.replace(/\s*\n\s*/g, '')) as Started
}

test.beforeEach(async () => {
  home = makeHome()
  root = realpathSync(makeProject(home, { git: true }))
  userDataDir = path.join(home, 'ud')
  agents = installFakeAgents(home)
  agents.set('codex-trusted', true)
  await launch()
  await page.evaluate(() => window.__cateE2E!.call('settings', 'set', { key: 'agentHookInjection', value: { codex: 'on' } }))
  control = (await seedOnCanvas(page, 'terminal', { x: 80, y: 80 })).panelId
  await expectTerminalText(page, control, /\S/)
})
test.afterEach(async () => closeApp(app, { home }))

const launches = () => agents.events('codex').filter((entry) => entry.event === 'launch')

test('places and launches a terminal while account inspection is stalled', async () => {
  // Populate menu availability, then stall the next background refresh.
  await page.getByRole('button', { name: 'New terminal', exact: true }).hover()
  await page.getByRole('option', { name: 'New Codex', exact: true }).click()
  agents.set('hold-probes', true)
  const inspection = page.evaluate(() => window.__cateE2E!.call('agents', 'setupInspect', { refresh: true })).catch(() => {})
  await expect.poll(() => existsSync(path.join(agents.state, 'probe-held'))).toBe(true)
  const before = await page.evaluate(() => window.__cateE2E!.panels().length)
  await page.getByRole('button', { name: 'Create new terminal at position 1', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.__cateE2E!.panels().length), { timeout: 4000 }).toBe(before + 1)
  await expect.poll(() => launches().length, { timeout: 4000 }).toBe(1)
  await inspection
})

test('an exited agent becomes an ordinary terminal without replaying its task', async () => {
  const started = await start('finish this [hold] [exit]')
  await expect.poll(() => agents.prompts('codex'), { timeout: 30_000 }).toEqual(['finish this [hold] [exit]'])
  const before = await page.evaluate((id) => window.__cateE2E!.sessionSnapshot(id), started.panelId) as { ptyId: string }
  agents.set('release', true)
  await expect.poll(async () => {
    const snapshot = await page.evaluate((id) => window.__cateE2E!.sessionSnapshot(id), started.panelId) as { ptyId: string; status: string }
    return snapshot.status === 'running' && snapshot.ptyId !== before.ptyId
  }).toBe(true)
  await expectTerminalText(page, started.panelId, 'FAKE_AGENT_READY')
  const shell = await runInTerminal(page, started.panelId, 'echo FALLBACK_SHELL_READY')
  expect(shell).toMatchObject({ code: 0, output: 'FALLBACK_SHELL_READY' })
  expect(launches()).toHaveLength(1)
})

test('starts a CLI agent in its interactive session, next to the calling terminal', async () => {
  test.setTimeout(120_000)
  const started = await start('--literal task; no shell')
  expect(started).toMatchObject({ agentId: 'codex' })
  // The prompt goes through the prompts like any other, never into argv.
  await expect.poll(() => agents.prompts('codex'), { timeout: 30_000 }).toEqual(['--literal task; no shell'])
  expect(launches()).toMatchObject([{ argv: [], cwd: root }])

  // Placed on the caller's canvas, and an agent panel like any other.
  const { places } = await layout(page)
  expect(places[started.panelId]).toMatchObject({ kind: 'canvas', canvasId: places[control].canvasId })
  await page.evaluate((id) => window.__cateE2E!.writeTerminal(id, 'typed by hand\r'), started.panelId)
  await expect.poll(() => agents.prompts('codex')).toEqual(['--literal task; no shell', 'typed by hand'])
})

test('a started agent keeps running when its panel moves to a detached window', async () => {
  test.setTimeout(120_000)
  const started = await start('detach this agent')
  await expect.poll(() => agents.prompts('codex'), { timeout: 30_000 }).toEqual(['detach this agent'])
  const windows = app.windows().length
  // Detaching is a placement op: the panel's session stays in the runtime.
  await page.evaluate((id) => window.__cateE2E!.propose({
    kind: 'placePanel',
    id,
    at: { to: 'window', windowId: crypto.randomUUID(), stackId: crypto.randomUUID() },
  }), started.panelId)
  await expect.poll(() => app.windows().length, { timeout: 15_000 }).toBeGreaterThan(windows)
  await page.evaluate((id) => window.__cateE2E!.writeTerminal(id, 'still-here\r'), started.panelId)
  await expect.poll(() => agents.prompts('codex')).toEqual(['detach this agent', 'still-here'])
  expect(launches()).toHaveLength(1)
})

test('restart resumes a started agent\'s session and does not replay its prompt', async () => {
  test.setTimeout(120_000)
  await start('finish once, never replay')
  await expect.poll(() => agents.prompts('codex'), { timeout: 30_000 }).toEqual(['finish once, never replay'])
  const [{ sessionId }] = launches()

  // A full app and runtime restart.
  await stopRuntimeGracefully(page, home)
  await closeApp(app)
  await launch()
  await expect.poll(() => launches().length, { timeout: 30_000 }).toBe(2)
  expect(launches()[1]).toMatchObject({ argv: ['resume', sessionId] })
  await page.waitForTimeout(5_000)
  expect(agents.prompts('codex')).toEqual(['finish once, never replay'])
})

test('action bar agent launch reaches the CLI', async () => {
  const samples: number[] = []
  for (let i = 0; i < 3; i++) {
    const started = performance.now()
    await page.getByRole('button', { name: 'New terminal', exact: true }).hover()
    await page.getByRole('option', { name: 'New Codex', exact: true }).click()
    // Placement picker: place the requested agent on the canvas.
    await page.getByRole('button', { name: 'Create new terminal at position 1', exact: true }).click()
    await expect.poll(() => launches().length, { timeout: 30_000 }).toBe(i + 1)
    samples.push(performance.now() - started)
    expect(samples.at(-1)).toBeLessThan(20_000)
  }
  console.log('action bar agent startup ms', samples)
})
