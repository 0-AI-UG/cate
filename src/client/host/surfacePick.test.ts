import { beforeAll, expect, it } from 'vitest'
import { createDocument } from '@workspace/document/contract'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { registerPanelDefinitions } from './definitions'
import { freshRecord } from './surfacePick'

beforeAll(() => registerPanelDefinitions(PANEL_DEFINITIONS))

it('keeps a worktree only on types that live in a checkout, and on the placeholder', () => {
  const doc = createDocument()
  expect(freshRecord(doc, 'browser', { worktreeId: 'w' })?.worktreeId).toBeUndefined()
  expect(freshRecord(doc, 'canvas', { worktreeId: 'w' })?.worktreeId).toBeUndefined()
  expect(freshRecord(doc, 'surface', { worktreeId: 'w' })?.worktreeId).toBe('w')
  expect(freshRecord(doc, 'terminal', { worktreeId: 'w' })?.worktreeId).toBe('w')
})
