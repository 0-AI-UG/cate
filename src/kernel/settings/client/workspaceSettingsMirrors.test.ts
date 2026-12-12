import { afterEach, expect, it, vi } from 'vitest'
import { setRuntimeResolver } from '@kernel/rpc/client'
import type { RuntimeProxy } from '@kernel/rpc/contract'
import { workspaceSettingsTable } from '@panels/settings'
import { createWorkspaceSettingsMirrors } from './workspaceSettingsMirrors'

function fakeRuntime(runtimeNetwork: string): RuntimeProxy {
  const settings = {
    set: async () => {},
    subscribe: () => ({
      onEvent: (listener: (event: unknown) => void) => {
        queueMicrotask(() => listener({ kind: 'snapshot', rev: 0, snapshot: { ...workspaceSettingsTable.defaults, runtimeNetwork } }))
        return () => {}
      },
      cancel: () => {},
      done: new Promise(() => {}),
    }),
  }
  return { settings } as unknown as RuntimeProxy
}

let stop: () => void = () => {}
afterEach(() => stop())

it('mirrors an open workspace on first use and drops it when its runtime goes', async () => {
  const runtimes = new Map<string, RuntimeProxy>([['ws', fakeRuntime('sameNetwork')]])
  const removeResolver = setRuntimeResolver((id) => runtimes.get(id) ?? null)
  const mirrors = createWorkspaceSettingsMirrors(workspaceSettingsTable)
  stop = () => { mirrors.dispose(); removeResolver() }

  expect(mirrors.of('closed')).toBeNull()
  expect(mirrors.values('closed')).toBe(workspaceSettingsTable.defaults)

  const one = vi.fn()
  const every = vi.fn()
  mirrors.subscribe(one, 'ws')
  mirrors.subscribe(every)
  const mirror = mirrors.of('ws')!
  expect(mirrors.of('ws')).toBe(mirror)
  await mirror.ready
  expect(mirrors.values('ws').runtimeNetwork).toBe('sameNetwork')
  expect(mirrors.values('ws')).toBe(mirrors.values('ws'))
  expect(one).toHaveBeenCalled()
  expect(every).toHaveBeenCalled()

  runtimes.delete('ws')
  setRuntimeResolver((id) => runtimes.get(id) ?? null)
  expect(mirrors.of('ws')).toBeNull()
  expect(mirrors.values('ws')).toBe(workspaceSettingsTable.defaults)
})
