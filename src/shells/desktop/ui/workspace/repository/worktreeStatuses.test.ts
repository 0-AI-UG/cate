import { expect, it } from 'vitest'
import type { PrStatusResult, WorktreeStatusResult } from '@workspace/repository/contract'
import { worktreeState, type WorktreePr } from '@workspace/repository/client'
import { worktreeFact } from './worktreeStatuses'

const status: WorktreeStatusResult = { branch: 'b', dirty: false, ahead: 0, behind: 0, staged: 0, unstaged: 0, untracked: 0, upstream: 'origin/b', unpublished: 0, atRisk: 0, base: { ref: 'origin/main', ahead: 0, behind: 0 } }
const pr = (state: string, extra: Partial<PrStatusResult> = {}): PrStatusResult => ({ number: 4, state, url: 'u', isDraft: false, checks: null, ahead: 0, ...extra })
const text = (s: WorktreeStatusResult | undefined, p?: WorktreePr, isPrimary = false) => worktreeFact(s, worktreeState({ isPrimary }, s, p))?.text ?? null

it('says one thing: the PR, else local changes, else what to pull', () => {
  expect(text(undefined)).toBeNull()
  expect(text(status, null)).toBeNull()
  expect(text({ ...status, dirty: true, unstaged: 1, behind: 2 })).toBe('1 uncommitted')
  expect(text({ ...status, behind: 1 })).toBe('1 to pull')
  expect(text({ ...status, dirty: true, unstaged: 1 }, pr('OPEN', { checks: 'fail' }))).toBe('#4 checks failing')
  expect(text(status, pr('OPEN', { checks: 'pending' }))).toBe('#4 checks running')
  expect(text(status, pr('OPEN', { checks: 'pass' }))).toBe('#4 open')
  expect(text(status, pr('OPEN', { isDraft: true }))).toBe('#4 draft')
  expect(text(status, pr('MERGED'))).toBe('#4 merged')
  // Commits made after the merge, or a new branch under an old PR's name.
  expect(text({ ...status, upstream: null, unpublished: 2 }, pr('MERGED', { ahead: 2 }))).toBe('not published')
  expect(text({ ...status, ahead: 1 }, pr('MERGED', { ahead: null }))).toBe('1 to push')
  expect(text(status, pr('CLOSED'))).toBe('#4 closed')
  expect(text(status, 'unknown')).toBe('PR unknown')
})

it('otherwise says what is left to push or publish, and never how far the base moved', () => {
  expect(text({ ...status, ahead: 2 })).toBe('2 to push')
  expect(text({ ...status, upstream: null, unpublished: 3 })).toBe('not published')
  expect(text({ ...status, base: { ref: 'origin/main', ahead: 1, behind: 12 } })).toBeNull()
})
