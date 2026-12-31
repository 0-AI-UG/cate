import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import { agentClisCapability } from '@services/agents/contract'
import { connectRefusingMachine } from '../../../../../test/refusingMachine'
import { useAgentClis } from './useAgentClis'

function Probe() {
  return <>{useAgentClis('m')?.error ?? 'unknown'}</>
}

it('follows the agent CLIs again once a computer that refused this client accepts it', async () => {
  const computer = connectRefusingMachine()
  let error = 'before'
  const unused = () => { throw new Error('not part of this fake') }
  computer.machine.server.register(agentClisCapability, {
    usageLimits: unused,
    refreshUsageRates: unused,
    setupCancel: unused,
    state: (_params, sink, _ctx) => { sink.emit({ kind: 'snapshot', rev: 0, snapshot: { agents: null, operations: [], error } }) },
  })
  const host = document.createElement('div')
  const root = createRoot(host)
  const shows = (text: string) => vi.waitFor(() => expect(host.textContent).toBe(text))
  try {
    root.render(<Probe />)
    await shows('before')
    await computer.refuse()
    await shows('unknown')
    error = 'after'
    await computer.acceptAgain()
    await shows('after')
  } finally {
    root.unmount()
    computer.dispose()
  }
})
