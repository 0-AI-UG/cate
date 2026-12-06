import { expect, it } from 'vitest'
import { createDocument, PANEL_TYPES } from '@workspace/document/contract'
import { definitionProblems } from './framework/contract'
import { BROWSER_KEYS } from '@services/browser/contract'
import { freshRecord, PANEL_DEFINITIONS, panelDefinition } from './definitions'

it('every panel definition meets the contract', () => {
  for (const definition of PANEL_DEFINITIONS) expect(definitionProblems(definition), definition.type).toEqual([])
})

it('lists each type once, and only document panel types', () => {
  const types = PANEL_DEFINITIONS.map((definition) => definition.type)
  expect(new Set(types).size).toBe(types.length)
  for (const type of types) expect(PANEL_TYPES).toContain(type)
  expect(panelDefinition('review')?.icon).toBe('git-compare')
})

it('the terminal finds through a rebindable command its view runs', () => {
  const find = panelDefinition('terminal')?.commands?.find((command) => command.id === 'find')
  expect(find).toMatchObject({ key: { key: 'f', command: true, control: false } })
  expect(find?.op).toBeUndefined()
})

it('the browser shows the keys of its own key table and claims the zoom keys', () => {
  const browser = panelDefinition('browser')!
  expect(Object.fromEntries((browser.commands ?? []).map((command) => [command.id, command.keyHint]))).toEqual({
    reload: BROWSER_KEYS.reload,
    reloadHard: BROWSER_KEYS.reloadHard,
    back: BROWSER_KEYS.back,
    forward: BROWSER_KEYS.forward,
  })
  expect(browser.claimsShortcuts).toEqual(expect.arrayContaining(['zoomIn', 'zoomOut', 'zoomReset']))
})

it('keeps a worktree only on types that live in a checkout, and on the placeholder', () => {
  const doc = createDocument()
  expect(freshRecord(doc, 'browser', { worktreeId: 'w' })?.worktreeId).toBeUndefined()
  expect(freshRecord(doc, 'canvas', { worktreeId: 'w' })?.worktreeId).toBeUndefined()
  expect(freshRecord(doc, 'surface', { worktreeId: 'w' })?.worktreeId).toBe('w')
  expect(freshRecord(doc, 'terminal', { worktreeId: 'w' })?.worktreeId).toBe('w')
})
