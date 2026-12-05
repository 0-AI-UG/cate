// The PTY's grid follows the panel only: scrollback appearing or being
// cleared must not resize it. A resize under a running TUI makes it redraw,
// and Claude Code's inline renderer leaves the old frame behind (duplicated
// lines at the old width).
import { test, expect, type Page } from '@playwright/test'
import { existsSync } from 'node:fs'
import { launchApp, closeApp, expectTerminalText } from './fixtures/electron-app'
import { create } from './fixtures/perf-helpers'

const quote = (value: string) => "'" + value.replaceAll("'", "'\"'\"'") + "'"

async function terminalOnCanvas(page: Page): Promise<string> {
  const { panelId } = await create(page, 'terminal', { x: 40, y: 40 })
  await expect(page.locator('.xterm')).toHaveCount(1)
  await page.waitForTimeout(1000) // the shell's prompt and the first fit
  return panelId
}

test('scrollback coming and going does not resize the PTY', async () => {
  const { electronApp, mainWindow: page } = await launchApp()
  try {
    const panelId = await terminalOnCanvas(page)
    // Logs every resize, fills the scrollback, then clears screen and
    // scrollback (as `clear` and full TUI repaints do).
    const script = String.raw`
const sizes = [];
process.stdout.on('resize', () => sizes.push(process.stdout.columns + 'x' + process.stdout.rows));
const start = process.stdout.columns + 'x' + process.stdout.rows;
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
(async () => {
  await wait(800);
  for (let i = 0; i < 200; i++) process.stdout.write('filler line ' + i + '\r\n');
  await wait(800);
  process.stdout.write('\x1b[H\x1b[2J\x1b[3J');
  await wait(800);
  for (let i = 0; i < 200; i++) process.stdout.write('filler again ' + i + '\r\n');
  await wait(800);
  process.stdout.write('RESIZES start=' + start + ' events=[' + sizes.join(',') + '] END\r\n');
})();
`
    await page.evaluate(({ id, command }) => window.__cateE2E!.writeTerminal(id, command), {
      id: panelId,
      command: `${quote(process.execPath)} -e ${quote(script)}\n`,
    })
    await expectTerminalText(page, panelId, /RESIZES start=\S+ events=\[[^\]]*\] END/, { timeout: 15_000 })
    const text = await page.evaluate((id) => window.__cateE2E!.terminalText(id), panelId)
    const line = text.match(/RESIZES start=\S+ events=\[[^\]]*\] END/)![0]
    console.log(line)
    expect(line).toMatch(/events=\[\] END/)
  } finally {
    await closeApp(electronApp)
  }
})

// Real Claude Code, one short model turn with the user's own login.
// CATE_CLAUDE_LIVE=1 CLAUDE_BIN=~/.local/bin/claude REAL_HOME=$HOME
test('Claude Code output is not duplicated', async () => {
  test.skip(process.env.CATE_CLAUDE_LIVE !== '1', 'Opt-in: runs a real Claude Code turn')
  test.setTimeout(240_000)
  const claude = process.env.CLAUDE_BIN!
  const realHome = process.env.REAL_HOME!
  expect(existsSync(claude)).toBe(true)
  const { electronApp, mainWindow: page } = await launchApp()
  try {
    const panelId = await terminalOnCanvas(page)
    const count = 70
    const prompt = `Do not use any tools. Reply with exactly ${count} lines and nothing else. Line i (i from 1 to ${count}) is "MARK-i:" followed by a plain sentence of about 14 words about rivers.`
    await page.evaluate(({ id, command }) => window.__cateE2E!.writeTerminal(id, command), {
      id: panelId,
      command: `HOME=${quote(realHome)} ${quote(claude)} --model haiku ${quote(prompt)}\n`,
    })
    const read = () => page.evaluate((id) => window.__cateE2E!.terminalText(id), panelId)
    let trusted = false
    // Accept the folder-trust prompt, then wait for the last line and the idle prompt.
    await expect.poll(async () => {
      const text = await read()
      if (!trusted && text.includes('Yes, I trust this folder')) {
        trusted = true
        await page.evaluate((id) => window.__cateE2E!.writeTerminal(id, '\x1b[B'), panelId)
        await page.waitForTimeout(500)
        await page.evaluate((id) => window.__cateE2E!.writeTerminal(id, '\r'), panelId)
      }
      return text.includes(`MARK-${count}:`)
    }, { timeout: 180_000, intervals: [2000] }).toBe(true).catch(async (error) => {
      console.log('SCREEN AT TIMEOUT:\n' + (await read()).slice(-3000))
      throw error
    })
    await page.waitForTimeout(4000)
    const text = await read()
    const counts = new Map<number, number>()
    for (const match of text.matchAll(/MARK-(\d+):/g)) counts.set(Number(match[1]), (counts.get(Number(match[1])) ?? 0) + 1)
    const duplicated = [...counts].filter(([, n]) => n > 1)
    console.log(`marks=${counts.size} duplicated=${JSON.stringify(duplicated)}`)
    // The prompt itself is echoed once ("MARK-i:"), not as a number.
    expect(counts.size).toBe(count)
    expect(duplicated).toEqual([])
  } finally {
    await closeApp(electronApp)
  }
})
