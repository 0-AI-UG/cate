// Context flowing to a terminal agent end to end: a Claude Code
// stand-in (fixtures/fake-claude.cjs) runs in a real Cate terminal a
// browser panel flows to and runs whatever hooks Cate installed for it. With the
// hooks, a typed prompt and `cate agent send` both carry the context once;
// without them the terminal's agent status line warns Cate integration off, and
// nothing is sent.

import { test, expect } from '@playwright/test'
import type { ElectronApplication, Page } from 'playwright'
import { existsSync, mkdirSync, readFileSync, realpathSync, symlinkSync } from 'node:fs'
import path from 'node:path'
import { closeApp, expectTerminalText, makeHome, makeProject, seedOnCanvas } from './fixtures/electron-app'
import { launchWithRuntime } from './fixtures/runtime-install'
import { cate, runInTerminal, shellQuote } from './fixtures/cate-terminal'

test.skip(process.platform === 'win32', 'the stand-in is started through a POSIX symlink')

let app: ElectronApplication
let page: Page
let home: string
let workspace: string
let out: string

test.beforeEach(async () => {
  home = makeHome()
  workspace = realpathSync(makeProject(home, { git: true }))
  out = path.join(home, 'fake-claude.jsonl')
  mkdirSync(path.join(home, 'bin'))
  ;({ electronApp: app, mainWindow: page } = await launchWithRuntime({ home, workspace }))
})
test.afterEach(async () => closeApp(app, { home }))

type Turn = { prompt: string; context: string | null }
const turns = (): Turn[] => existsSync(out)
  ? readFileSync(out, 'utf8').trim().split('\n').filter(Boolean).map((line) => JSON.parse(line) as Turn)
  : []
const context = () => page.getByRole('button', { name: /^Connected context:/ })
/** Focuses the canvas node holding the status line, so its controls take clicks. */
async function focusStatusLine(): Promise<void> {
  const node = page.locator('[data-node-id]', { has: page.locator('[data-agent-status-line]') })
  const unfocused = node.locator('[data-unfocused-overlay]')
  if (await unfocused.isVisible()) await unfocused.click()
}

/** A terminal connected to a browser panel, running the stand-in under the
 *  agent's process name. */
async function startConnectedAgent(expectHooks: boolean): Promise<string> {
  const binary = path.join(home, 'bin', 'claude')
  symlinkSync(process.execPath, binary)
  const terminal = (await seedOnCanvas(page, 'terminal', { x: 80, y: 80 })).panelId
  const browser = (await seedOnCanvas(page, 'browser', { x: 900, y: 80 })).panelId
  await page.evaluate(({ from, to }) => window.__cateE2E!.propose({
    kind: 'addRelation',
    relation: { id: crypto.randomUUID(), from: { kind: 'panel', id: to }, to: { kind: 'panel', id: from } },
  }), { from: terminal, to: browser })
  await expectTerminalText(page, terminal, /\S/)
  const fixture = path.resolve(__dirname, 'fixtures/fake-claude.cjs')
  const command = `${shellQuote(binary)} ${shellQuote(fixture)} ${shellQuote(out)}\r`
  await page.evaluate(({ id, command }) => window.__cateE2E!.writeTerminal(id, command), { id: terminal, command })
  await expectTerminalText(page, terminal, `FAKE_CLAUDE_READY hooks=${expectHooks}`, { timeout: 20_000 })
  return terminal
}

async function typePrompt(terminal: string, prompt: string): Promise<void> {
  const before = turns().length
  await page.evaluate(({ id, data }) => window.__cateE2E!.writeTerminal(id, data), { id: terminal, data: `${prompt}\r` })
  await expect.poll(() => turns().length, { timeout: 20_000 }).toBe(before + 1)
}

test('an agent without Cate hooks gets a Cate integration off warning and no context', async () => {
  const terminal = await startConnectedAgent(false)
  await expect(page.getByRole('button', { name: 'Cate integration off' })).toBeVisible({ timeout: 20_000 })
  await typePrompt(terminal, 'hello')
  expect(turns()).toEqual([{ prompt: 'hello', context: null }])
})

test('with Cate hooks a typed prompt carries the context once', async () => {
  await page.evaluate(() => window.__cateE2E!.call('settings', 'set', { key: 'agentHookInjection', value: { 'claude-code': 'on' } }))
  const terminal = await startConnectedAgent(true)
  await expect(context()).toHaveAccessibleName('Connected context: Next message', { timeout: 20_000 })
  await page.evaluate((id) => window.__cateE2E!.writeTerminal(id, 'Use '), terminal)
  await expectTerminalText(page, terminal, /^Use *$/m)
  await focusStatusLine()
  const reference = page.getByRole('button', { name: 'Insert reference to Browser' })
  await reference.click()
  expect(turns()).toEqual([])
  await typePrompt(terminal, 'check this')
  await typePrompt(terminal, 'second')
  const [first, second] = turns()
  expect(first.prompt).toMatch(/^Use "Browser" \(browser, panel [^)]+\) check this$/)
  expect(first.context).toContain('From "Browser" (browser, panel ')
  expect(second).toEqual({ prompt: 'second', context: null })
  await expect(context()).toHaveAccessibleName('Connected context: Auto')
})

test('Preview sent context opens an editor at the chosen canvas spot', async () => {
  await page.evaluate(() => window.__cateE2E!.call('settings', 'set', { key: 'agentHookInjection', value: { 'claude-code': 'on' } }))
  await startConnectedAgent(true)
  await expect(context()).toHaveAccessibleName('Connected context: Next message', { timeout: 20_000 })
  await focusStatusLine()
  await context().click()
  await page.getByRole('button', { name: 'Create new editor at position 1', exact: true }).click()
  const title = 'Context.md'
  const previewId = () => page.evaluate((name) => window.__cateE2E!.panels().find((panel) => panel.title === name)?.id, title)
  await expect.poll(previewId).toBeTruthy()
  const id = await previewId()
  const editor = page.locator(`[data-node-id][data-active-panel-id="${id}"]`)
  await expect(editor.locator('.view-lines')).toContainText('Browser')
  await expect(page.getByRole('dialog', { name: title })).toHaveCount(0)
  expect(turns()).toEqual([])
})

test('a note reaches the agent through an area port, with cate agent send', async () => {
  await page.evaluate(() => window.__cateE2E!.call('settings', 'set', { key: 'agentHookInjection', value: { 'claude-code': 'on' } }))
  const terminal = await startConnectedAgent(true)
  const control = (await seedOnCanvas(page, 'terminal', { x: 80, y: 900 })).panelId
  await expect.poll(() => page.evaluate((id) => window.__cateE2E!.call('agents', 'panel', { panelId: id }), terminal), { timeout: 20_000 })
    .toMatchObject({ agentId: 'claude-code', canReceivePrompt: true })
  await page.evaluate((terminal) => {
    const e2e = window.__cateE2E!
    const canvasId = e2e.panels().find((panel) => panel.type === 'canvas')!.canvasId!
    const port = { kind: 'area' as const, id: 'area', port: 'in' as const }
    e2e.propose({ kind: 'addArea', canvasId, area: { id: 'area', title: 'Work', rect: { origin: { x: 40, y: 20 }, size: { width: 800, height: 600 } } } })
    e2e.propose({ kind: 'addNote', canvasId, note: { id: 'note', text: 'Use pnpm', rect: { origin: { x: -400, y: 80 }, size: { width: 200, height: 120 } } } })
    e2e.propose({ kind: 'addRelation', relation: { id: 'note-port', from: { kind: 'note', id: 'note' }, to: port } })
    e2e.propose({ kind: 'addRelation', relation: { id: 'port-terminal', from: port, to: { kind: 'panel', id: terminal } } })
  }, terminal)
  await expect(page.getByRole('button', { name: 'Insert note Use pnpm' })).toBeVisible()
  const result = await runInTerminal(page, control, cate('agent', 'send', '--panel', terminal, 'sent prompt'))
  expect(result.code, result.output).toBe(0)
  await expect.poll(() => turns().length, { timeout: 20_000 }).toBe(1)
  expect(turns()[0].prompt).toBe('sent prompt')
  expect(turns()[0].context).toContain('Browser')
  expect(turns()[0].context).toContain('From a note:\nUse pnpm')
})
