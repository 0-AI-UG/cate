import { afterEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { WorkspaceProxy } from '@kernel/rpc/contract'
import { setWorkspaceResolver } from '@kernel/rpc/client'
import { useWorkspaceRoot } from './index'

let root: Root | null = null
afterEach(() => {
  act(() => root?.unmount())
  root = null
})

function Probe({ id }: { id: string }) {
  return <span>{useWorkspaceRoot(id) || 'unknown'}</span>
}

describe('useWorkspaceRoot', () => {
  it('reports the canonical root once the workspace is open', async () => {
    const host = document.createElement('div')
    root = createRoot(host)
    await act(async () => root!.render(<><Probe id="local:/tmp/p" /><Probe id="local:/tmp/p" /></>))
    expect(host.textContent).toBe('unknownunknown')
    const info = vi.fn(async () => ({ root: '/private/tmp/p' }))
    const runtime = { workspace: { info } } as unknown as WorkspaceProxy
    const uninstall = setWorkspaceResolver(() => runtime)
    await act(async () => { await Promise.resolve() })
    expect(host.textContent).toBe('/private/tmp/p/private/tmp/p')
    expect(info).toHaveBeenCalledOnce()
    uninstall()
  })
})
