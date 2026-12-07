import { expect, it } from 'vitest'
import { humanStatus } from './worktreeStatuses'

const status = { branch: 'b', dirty: false, ahead: 0, behind: 0, staged: 0, unstaged: 0, untracked: 0 }

it('describes worktree status in plain language', () => {
  expect(humanStatus(undefined, 'main')).toBeNull()
  expect(humanStatus({ ...status, dirty: true, unstaged: 1 }, 'main')?.text).toBe('1 unsaved change')
  expect(humanStatus({ ...status, dirty: true }, 'main')?.text).toBe('unsaved changes')
  expect(humanStatus({ ...status, ahead: 2, behind: 1 }, 'main')?.text).toBe('2 to publish · 1 behind')
  expect(humanStatus({ ...status, behind: 3 }, 'main')?.text).toBe('3 behind main')
  expect(humanStatus(status, 'main')?.text).toBe('in sync')
})
