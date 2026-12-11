// Canvas zoom must not resize the PTY: the panel's layout size stays, only
// the resolution its glyphs render at changes. A resize under Claude Code
// makes it redraw, and its inline renderer leaves the old frame behind
// (duplicated lines at the old width).
import { test, expect } from '@playwright/test'
import { launchApp, closeApp, expectTerminalText } from './fixtures/electron-app'
import { create } from './fixtures/perf-helpers'

const quote = (value: string) => "'" + value.replaceAll("'", "'\"'\"'") + "'"

test('zooming the canvas does not resize the PTY', async () => {
  test.setTimeout(120_000)
  const { electronApp, mainWindow: page } = await launchApp()
  try {
    const { panelId } = await create(page, 'terminal', { x: 40, y: 40 })
    await expect(page.locator('.xterm')).toHaveCount(1)
    await page.waitForTimeout(1000) // the shell's prompt and the first fit
    const script = `
const sizes = [];
const size = () => process.stdout.columns + 'x' + process.stdout.rows;
process.stdout.on('resize', () => sizes.push(size()));
process.stdin.setRawMode(true);
let check = 0;
process.stdin.on('data', () => console.log('ZOOM-CHECK-' + (++check) + ' ' + size() + ' events=[' + sizes.join(',') + '] END'));
console.log('ZOOM-READY ' + size() + ' END');
`
    const write = (data: string) => page.evaluate(({ id, data }) => window.__cateE2E!.writeTerminal(id, data), { id: panelId, data })
    await write(`${quote(process.execPath)} -e ${quote(script)}\r`)
    await expectTerminalText(page, panelId, /ZOOM-READY \d+x\d+ END/)
    const text = await page.evaluate((id) => window.__cateE2E!.terminalText(id), panelId)
    const initial = text.match(/ZOOM-READY (\d+x\d+) END/)![1]
    // Across every render scale step and back.
    const zooms = [1.1, 1.2, 1.3, 1.45, 1.6, 1.8, 2.1, 2.4, 3, 1.7, 1.25, 1.05, 0.8, 1]
    for (const [index, zoom] of zooms.entries()) {
      await page.evaluate((z) => window.__cateE2E!.setZoom(z), zoom)
      await page.waitForTimeout(400)
      await write('z')
      await expectTerminalText(page, panelId, `ZOOM-CHECK-${index + 1} ${initial} events=[] END`)
    }
  } finally {
    await closeApp(electronApp)
  }
})
