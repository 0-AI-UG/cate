import { expect, it } from 'vitest'
import type { PrStatusResult, WorktreeStatusResult } from '@workspace/repository/contract'
import { nextWorktreeStep, worktreeState, type WorktreePr } from '@workspace/repository/client'
import { fetchedLabel, worktreeFacts } from './worktreeStatuses'

const status: WorktreeStatusResult = { branch: 'b', dirty: false, ahead: 0, behind: 0, staged: 0, unstaged: 0, untracked: 0, upstream: 'origin/b', unpublished: 0, base: { ref: 'origin/main', ahead: 0, behind: 0 } }
const pr = (state: string, extra: Partial<PrStatusResult> = {}): PrStatusResult => ({ number: 4, state, url: 'u', isDraft: false, checks: null, ...extra })
const texts = (s: WorktreeStatusResult | undefined, p?: WorktreePr, isPrimary = false) => worktreeFacts(s, worktreeState({ isPrimary }, s, p)).map((f) => f.text)

it('describes local work, the distance from the base and the PR', () => {
  expect(texts(undefined)).toEqual([])
  expect(texts(status, null)).toEqual(['up to date'])
  expect(texts({ ...status, dirty: true, unstaged: 1 })).toEqual(['1 uncommitted'])
  expect(texts({ ...status, ahead: 2, behind: 1 })).toEqual(['2 to push', '1 to pull'])
  expect(texts({ ...status, upstream: null, unpublished: 3 })).toEqual(['not published · 3 commits'])
  expect(texts({ ...status, base: { ref: 'origin/main', ahead: 1, behind: 12 } })).toEqual(['12 behind origin/main'])
  expect(texts(status, pr('OPEN', { checks: 'pending' }))).toEqual(['#4 open · checks running'])
  expect(texts(status, pr('OPEN', { isDraft: true }))).toEqual(['#4 draft'])
  expect(texts(status, pr('MERGED'))).toEqual(['#4 merged'])
  expect(texts(status, 'unknown')).toEqual(['PR unknown'])
})

it('never calls the base checkout behind itself', () => {
  expect(texts({ ...status, branch: 'main', upstream: 'origin/main', behind: 2, base: { ref: 'origin/main', ahead: 0, behind: 2 } }, undefined, true)).toEqual(['2 to pull'])
})

it('offers one next step for where the work stands', () => {
  const step = (s: WorktreeStatusResult, p: WorktreePr | undefined) => nextWorktreeStep(worktreeState({ isPrimary: false }, s, p), p !== undefined)
  expect(step({ ...status, upstream: null, unpublished: 1 }, null)).toBe('publish')
  expect(step(status, null)).toBe('createPr')
  expect(step(status, undefined)).toBeNull()
  expect(step({ ...status, ahead: 1 }, null)).toBe('push')
  expect(step({ ...status, ahead: 1 }, pr('OPEN'))).toBe('push')
  expect(step(status, pr('OPEN'))).toBeNull()
  expect(step(status, pr('MERGED'))).toBeNull()
  expect(step(status, 'unknown')).toBeNull()
})

it('says how long ago the last fetch was', () => {
  expect(fetchedLabel(null, 0)).toBe('')
  expect(fetchedLabel(0, 30_000)).toBe('fetched just now')
  expect(fetchedLabel(0, 5 * 60_000)).toBe('fetched 5 min ago')
  expect(fetchedLabel(0, 3 * 3_600_000)).toBe('fetched 3 h ago')
})
