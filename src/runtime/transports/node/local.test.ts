import { mkdtempSync, rmSync } from 'node:fs'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { afterEach, expect, it, vi } from 'vitest'
import { dialLocalRetrying } from './local'

afterEach(() => { vi.useRealTimers() })

it('reaches a runtime within 20 ms of it binding its socket', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cate-dial-'))
  const endpoint = process.platform === 'win32' ? `\\\\.\\pipe\\cate-dial-${process.pid}` : path.join(dir, 's')
  const server = net.createServer()
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  try {
    let reached = false
    const dial = dialLocalRetrying(endpoint, { budgetMs: 10_000 }).then((duplex) => { reached = true; return duplex })
    await sleep(100)
    expect(reached).toBe(false)
    await new Promise<void>((resolve) => server.listen(endpoint, resolve))
    vi.advanceTimersByTime(20)
    // Not vi.waitFor: it advances the faked timers.
    for (let i = 0; i < 100 && !reached; i++) await sleep(10)
    expect(reached).toBe(true)
    ;(await dial).close()
  } finally {
    server.close()
    rmSync(dir, { recursive: true, force: true })
  }
})
