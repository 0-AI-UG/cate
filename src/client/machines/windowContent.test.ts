import { describe, expect, it } from 'vitest'
import { reconcileSelection, selectionAfter, windowContent } from './windowContent'
import type { WorkspaceEntry } from './machineList'

const entry = (id: string): WorkspaceEntry => ({ id, machine: 'this', root: `/${id}`, name: id, lastOpenedAt: 0, open: false, work: [], devices: [] })

describe('windowContent', () => {
  it('shows the welcome screen with no workspace at all, or none of the listed selected', () => {
    expect(windowContent(null, [])).toEqual({ kind: 'welcome' })
    expect(windowContent('a', [])).toEqual({ kind: 'welcome' })
    expect(windowContent(null, [entry('a')])).toEqual({ kind: 'welcome' })
    // Selected, then removed from the list (here or in another window).
    expect(windowContent('gone', [entry('a')])).toEqual({ kind: 'welcome' })
  })

  it('shows the selected workspace while it is listed', () => {
    expect(windowContent('a', [entry('a'), entry('b')])).toEqual({ kind: 'workspace', workspaceId: 'a' })
  })
})

describe('selectionAfter', () => {
  it('moves to the next workspace still open and listed, else to none', () => {
    expect(selectionAfter('a', ['a', 'b'], [entry('a'), entry('b')])).toBe('b')
    expect(selectionAfter('a', ['a', 'gone', 'c'], [entry('a'), entry('c')])).toBe('c')
    expect(selectionAfter('a', ['a'], [entry('a')])).toBeNull()
  })
})

describe('reconcileSelection', () => {
  it('keeps a listed selection, and none', () => {
    expect(reconcileSelection('a', { entries: [entry('a')], open: ['b'] })).toBe('a')
    expect(reconcileSelection(null, { entries: [entry('a')], open: ['a'] })).toBeNull()
  })

  it('moves off a removed selection', () => {
    expect(reconcileSelection('a', { entries: [entry('b')], open: ['b'] })).toBe('b')
    expect(reconcileSelection('a', { entries: [], open: [] })).toBeNull()
  })
})
