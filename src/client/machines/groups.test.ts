import { describe, expect, it } from 'vitest'
import { backgroundWorkspaces, groupByMachine, workspaceLocation, type ClientMachine, type WorkspaceEntry } from './machineList'

const machine = (key: string, kind: ClientMachine['kind'], name: string): ClientMachine => ({ key, kind, name, state: null, live: false })
const machines = [machine('this', 'this', 'This computer'), machine('ssh:ssh box', 'ssh', 'box'), machine('paired:M1', 'paired', 'studio')]
const entry = (on: string, id: string, open = false): WorkspaceEntry => ({ id: `${on}/${id}`, machine: on, root: `/${id}`, name: id, lastOpenedAt: 0, open, work: [], devices: [] })

describe('groupByMachine', () => {
  it('lists every machine in its order with its shown workspaces, also one without any', () => {
    const entries = [entry('ssh:ssh box', 'a'), entry('this', 'x'), entry('ssh:ssh box', 'b'), entry('this', 'y')]
    expect(groupByMachine({ machines, entries }).map((g) => [g.machine.name, g.entries.map((e) => e.name)])).toEqual([
      ['This computer', ['x', 'y']],
      ['box', ['a', 'b']],
      ['studio', []],
    ])
  })
})

it('names the machine of a folder that is not on this one', () => {
  expect(workspaceLocation(entry('this', 'x'), machines[0])).toBe('/x')
  expect(workspaceLocation(entry('ssh:ssh box', 'a'), machines[1])).toBe('box:/a')
})

it('lists what runs although the sidebar does not show it', () => {
  const shown = entry('this', 'shown', true)
  const hidden = entry('this', 'hidden', true)
  expect(backgroundWorkspaces({ machines, open: [], entries: [shown], recent: [shown, hidden, entry('this', 'closed')] })).toEqual([hidden])
})
