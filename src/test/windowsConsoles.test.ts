// Issue #882: the runtime runs detached with no console, so any console
// program it starts without `windowsHide` gets a console window of its own
// that flashes on screen. This runs the real keep-awake helper, usage probe
// and file watcher inside such a process and checks what they start.

import { spawn, execFileSync, type ChildProcess } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { build } from 'esbuild'
import { afterEach, describe, expect, it } from 'vitest'

const ROOT = fileURLToPath(new URL('../..', import.meta.url))

const HARNESS = `
import { join } from 'node:path'
import { createPowerService } from '@runtime/power/runtime/power'
import { probeJsonLines } from '@services/agents/runtime/usage/probe'
import { createWatchPool } from '@workspace/files/runtime/watchPool'

const dir = process.argv[2]
process.env.PATH = join(dir, 'bin') + ';' + process.env.PATH
createPowerService({ busy: () => true })
probeJsonLines({
  command: 'powershell.exe', args: ['-NoProfile', '-Command', 'Start-Sleep 60'], cwd: dir, env: process.env,
  converse: () => undefined, answer: () => undefined,
}).catch(() => undefined)
createWatchPool(() => []).subscribe(join(dir, 'watched'), () => undefined)
setTimeout(() => process.stdout.write('ready\\n'), 3000)
setInterval(() => undefined, 1 << 30)
`

// Prints "<pid> visible|hidden" for each powershell.exe child of the harness.
const CHECK = `
$k = Add-Type -Name Con -Namespace Probe -PassThru -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern bool FreeConsole();
[DllImport("kernel32.dll")] public static extern bool AttachConsole(uint pid);
[DllImport("kernel32.dll")] public static extern IntPtr GetConsoleWindow();
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
'@
$kids = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($args[0])" | Where-Object Name -eq 'powershell.exe'
$out = foreach ($p in $kids) {
  [void]$k::FreeConsole()
  if (-not $k::AttachConsole([uint32]$p.ProcessId)) { "$($p.ProcessId) hidden"; continue }
  $h = $k::GetConsoleWindow()
  if ($h -ne [IntPtr]::Zero -and $k::IsWindowVisible($h)) { "$($p.ProcessId) visible" } else { "$($p.ProcessId) hidden" }
}
[void]$k::FreeConsole()
$out
`

describe.runIf(process.platform === 'win32')('runtime child processes on Windows', () => {
  let harness: ChildProcess | null = null
  let dir = ''

  afterEach(() => {
    if (harness?.pid) try { execFileSync('taskkill', ['/pid', String(harness.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' }) } catch { /* gone */ }
    harness = null
    if (dir) rmSync(dir, { recursive: true, force: true })
  })

  it('open no visible console window and never probe for watchman', async () => {
    dir = mkdtempSync(join(tmpdir(), 'cate-consoles-'))
    mkdirSync(join(dir, 'bin'))
    mkdirSync(join(dir, 'watched'))
    const marker = join(dir, 'watchman-probed')
    writeFileSync(join(dir, 'bin', 'watchman.cmd'), `@echo probed> "${marker}"\r\n@exit /b 1\r\n`)
    const check = join(dir, 'check.ps1')
    writeFileSync(check, CHECK)

    // Bundled under node_modules so the native watcher resolves.
    const bundle = join(ROOT, 'node_modules', '.cache', 'windows-consoles', 'harness.cjs')
    await build({
      stdin: { contents: HARNESS, resolveDir: join(ROOT, 'src', 'test'), loader: 'ts' },
      bundle: true, platform: 'node', format: 'cjs', outfile: bundle, logLevel: 'silent',
      tsconfig: join(ROOT, 'tsconfig.json'), external: ['@parcel/watcher'],
    })

    // Like the runtime's `serve`: detached, so it has no console of its own.
    const child = spawn(process.execPath, [bundle, dir], { detached: true, windowsHide: true, stdio: ['ignore', 'pipe', 'inherit'] })
    harness = child
    await new Promise<void>((resolve, reject) => {
      child.once('exit', (code) => reject(new Error(`harness exited with ${code}`)))
      child.stdout!.on('data', (chunk: Buffer) => { if (chunk.toString().includes('ready')) resolve() })
    })

    const consoles = execFileSync('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', check, String(child.pid)],
      { encoding: 'utf8', windowsHide: true }).trim().split(/\r?\n/).filter(Boolean)
    // The keep-awake helper and the usage probe.
    expect(consoles).toHaveLength(2)
    expect({ visible: consoles.filter((line) => line.endsWith('visible')), watchmanProbed: existsSync(marker) })
      .toEqual({ visible: [], watchmanProbed: false })
  }, 60_000)
})
