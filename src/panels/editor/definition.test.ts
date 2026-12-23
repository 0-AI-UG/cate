import { expect, it } from 'vitest'
import { editorDefinition } from './definition'

const record = (filePath: string) => ({ id: 'e', type: 'editor' as const, title: 'Untitled', fields: { filePath } })

it('describes a file by its path, and a draft by nothing', () => {
  expect(editorDefinition.describe?.(record('/repo/notes.md'))).toBe('/repo/notes.md')
  expect(editorDefinition.describe?.(record('/repo/.cate/tmp/0f8fad5b-d9cb-469f-a165-70867728950e.md'))).toBeUndefined()
})

it('opens with the file tree only without a file, unless asked otherwise', () => {
  const fields = (options: Parameters<NonNullable<typeof editorDefinition.fields>>[0]) => editorDefinition.fields!(options)
  expect(fields({})).toEqual({})
  expect(fields({ filePath: '/repo/a.md' })).toEqual({ filePath: '/repo/a.md', hideTree: true })
  expect(fields({ filePath: '/repo/a.md', showTree: true })).toEqual({ filePath: '/repo/a.md' })
  expect(fields({ showTree: false })).toEqual({ hideTree: true })
  expect(fields({ filePath: '/repo/a.md', treeOnly: true })).toEqual({ filePath: '/repo/a.md', treeOnly: true })
})
