// Agents whose status does not reach Cate: two Claude Code stand-ins
// (fixtures/fake-claude.cjs) run without Cate integration in real terminals, and
// the sidebar shows one warning for both instead of a thread each.
// E2E_SCREENSHOT_DIR, when set, keeps screenshots of the sidebar and window.

import { test, expect } from '@playwright/test'
import type { ElectronApplication, Page } from 'playwright'
import { mkdirSync, realpathSync, symlinkSync } from 'node:fs'
import path from 'node:path'
import { closeApp, expectTerminalText, makeHome, makeProject, seedOnCanvas } from './fixtures/electron-app'
import { launchWithRuntime } from './fixtures/runtime-install'
import { shellQuote } from './fixtures/cate-terminal'

test.skip(process.platform === 'win32', 'the stand-in is started through a POSIX symlink')

let app: ElectronApplication
let page: Page
let home: string

test.beforeEach(async () => {
  home = makeHome()
  const workspace = realpathSync(makeProject(home, { git: true }))
  mkdirSync(path.join(home, 'bin'))
  symlinkSync(process.execPath, path.join(home, 'bin', 'claude'))
  ;({ electronApp: app, mainWindow: page } = await launchWithRuntime({ home, workspace }))
})
test.afterEach(async () => closeApp(app, { home }))

async function startAgentWithoutHooks(x: number): Promise<void> {
  const terminal = (await seedOnCanvas(page, 'terminal', { x, y: 80 })).panelId
  await expectTerminalText(page, terminal, /\S/)
  const fixture = path.resolve(__dirname, 'fixtures/fake-claude.cjs')
  const out = path.join(home, `fake-claude-${x}.jsonl`)
  const command = `${shellQuote(path.join(home, 'bin', 'claude'))} ${shellQuote(fixture)} ${shellQuote(out)}\r`
  await page.evaluate(({ id, command }) => window.__cateE2E!.writeTerminal(id, command), { id: terminal, command })
  await expectTerminalText(page, terminal, 'FAKE_CLAUDE_READY hooks=false', { timeout: 20_000 })
}

test('agents without Cate integration share one sidebar warning', async () => {
  await startAgentWithoutHooks(80)
  await startAgentWithoutHooks(900)
  const warning = page.locator('[data-unreported-agents]')
  await expect(warning).toHaveCount(1, { timeout: 20_000 })
  await expect(warning).toContainText('2 agents without Cate integration', { timeout: 20_000 })
  await expect(page.locator('[data-thread]')).toHaveCount(0)

  const dir = process.env.E2E_SCREENSHOT_DIR
  const sidebar = page.locator('[data-app-sidebar="left"][data-sidebar-scrollarea]')
  if (dir) await sidebar.screenshot({ path: path.join(dir, 'sidebar-unreported-agents.png') })

  // Hovering lights the row up and explains it.
  const background = () => warning.evaluate((el) => getComputedStyle(el).backgroundColor)
  const resting = await background()
  await warning.hover()
  await expect.poll(background).not.toBe(resting)
  await expect(page.getByRole('tooltip')).toHaveText('Open agent settings')
  if (dir) await sidebar.screenshot({ path: path.join(dir, 'sidebar-unreported-agents-hover.png') })

  // Clicking opens the agent settings.
  await warning.click()
  await expect(page.locator('[data-agent-setup-id="claude-code"]')).toBeVisible({ timeout: 10_000 })
  if (dir) await page.screenshot({ path: path.join(dir, 'settings-from-warning.png') })
})
