import { expect, it } from 'vitest'
import { WORKTREE_HUES } from '../contract'
import { nextWorktreeColor } from './worktreeColor'

it('gives every hue before any bright shade, then the least used again', () => {
  const worktrees: { color: string }[] = []
  const add = (count: number) => { for (let i = 0; i < count; i++) worktrees.push({ color: nextWorktreeColor(worktrees) }) }
  add(6)
  expect(worktrees.map((worktree) => worktree.color)).toEqual([...WORKTREE_HUES])
  add(6)
  expect(new Set(worktrees.map((worktree) => worktree.color)).size).toBe(12)
  expect(nextWorktreeColor(worktrees)).toBe('green')
})

it('gives a freed or recolored hue again before a new shade', () => {
  expect(nextWorktreeColor([{ color: 'green' }, { color: 'blue' }])).toBe('magenta')
  expect(nextWorktreeColor([{ color: 'green' }, { color: '#123456' }])).toBe('magenta')
})
