import { expect, it } from 'vitest'
import { createBusyRegistry } from './busy'
import { createKeepRunning, IN_USE_MS, type KeepRunningClient } from './keepRunning'

const device = { publicKey: 'd1' }

function setup(server = false) {
  const state = { agents: false, commands: false, programs: false, clients: [] as KeepRunningClient[], now: 1_000_000 }
  const work = createBusyRegistry()
  work.contribute('agents', () => state.agents)
  work.contribute('commands', () => state.commands)
  return { state, keeps: createKeepRunning({ server, work, programs: () => state.programs, clients: () => state.clients, now: () => state.now }) }
}

it('goes on while agents work, not for a command', () => {
  const { state, keeps } = setup()
  state.commands = state.programs = true
  expect(keeps.now()).toBe(false)
  state.agents = true
  expect(keeps.now()).toBe(true)
  // It stops once they are done.
  expect(keeps.without('d1')).toBe(false)
})

it('goes on for any program on a server, an agent at its prompt included, and not without one', () => {
  const { state, keeps } = setup(true)
  expect(keeps.now()).toBe(false)
  expect(keeps.without('d1')).toBe(false)
  state.programs = true
  expect(keeps.now()).toBe(true)
  expect(keeps.without('d1')).toBe(true)
})

it('goes on while a client is attentive and acted lately, whatever client it is', () => {
  const { state, keeps } = setup()
  state.clients = [{ attentive: true, lastActiveAt: state.now - IN_USE_MS, device }]
  expect(keeps.now()).toBe(false)
  state.clients = [{ attentive: false, lastActiveAt: state.now, device }]
  expect(keeps.now()).toBe(false)
  state.clients = [{ attentive: true, lastActiveAt: state.now - IN_USE_MS + 1, device }]
  expect(keeps.now()).toBe(true)
  expect(keeps.without('d1')).toBe(false)
  expect(keeps.without('d2')).toBe(true)
})
