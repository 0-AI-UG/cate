import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import { connectRefusingMachine } from '../../../../../test/refusingMachine'
import { useConnectedClients } from './useConnectedClients'

function Probe() {
  return <>{useConnectedClients('m').map((client) => client.device.name).join() || 'nobody'}</>
}
const device = (name: string) => ({ clientId: name, device: { name, publicKey: name }, features: [] })

it('shows who is connected again once a computer that refused this client accepts it', async () => {
  const computer = connectRefusingMachine()
  const host = document.createElement('div')
  const root = createRoot(host)
  const shows = (text: string) => vi.waitFor(() => expect(host.textContent).toBe(text))
  try {
    computer.machine.info.clients = [device('phone')]
    root.render(<Probe />)
    await shows('phone')
    await computer.refuse()
    await shows('nobody')
    computer.machine.info.clients = [device('laptop')]
    await computer.acceptAgain()
    await shows('laptop')
  } finally {
    root.unmount()
    computer.dispose()
  }
})
