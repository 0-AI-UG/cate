import { expect, it } from 'vitest'
import { formatOutput } from './format'

it('lists notes by their first line, with their area and author', () => {
  const text = formatOutput('noteList', [
    { noteId: 'aaaaaaaa-1', text: 'Use pnpm\nnot npm', author: 'Anna', area: 'API' },
    { noteId: 'bbbbbbbb-2', text: 'Loose' },
  ])
  const [head, first, second] = text.split('\n')
  expect(head).toMatch(/^ID\s+AREA\s+AUTHOR\s+TEXT$/)
  expect(first).toMatch(/^aaaaaaaa\S*\s+API\s+Anna\s+Use pnpm$/)
  expect(second).toMatch(/Loose$/)
  expect(text).not.toContain('not npm')
  expect(formatOutput('noteList', [])).toBe('(no notes)')
})

it("lists areas and marks the caller's", () => {
  const lines = formatOutput('areaList', [
    { areaId: 'outer-id', title: 'Feature', here: false },
    { areaId: 'inner-id', title: 'API', here: true, worktreeId: 'wt' },
  ]).split('\n')
  expect(lines[1]).not.toContain('*')
  expect(lines[2]).toMatch(/^\*\s+\S+\s+wt\s+API$/)
  expect(formatOutput('areaList', [])).toBe('(no areas)')
})
