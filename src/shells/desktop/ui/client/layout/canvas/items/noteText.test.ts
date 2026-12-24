import { expect, it } from 'vitest'
import { continueList } from './noteText'

it('goes on with a list, ends it on an empty item, and leaves other text alone', () => {
  expect(continueList('Todo\n- one')).toEqual({ insert: '\n- ' })
  expect(continueList('  * one')).toEqual({ insert: '\n  * ' })
  expect(continueList('9. nine')).toEqual({ insert: '\n10. ' })
  expect(continueList('- one\n- ')).toEqual({ end: 2 })
  expect(continueList('plain')).toBeNull()
})
