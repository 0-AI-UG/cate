import path from 'node:path'
import { describe, expect, it } from 'vitest'
import { callEdits } from './callEdits'

const cwd = path.resolve('/work/repo')
const file = path.join(cwd, 'src', 'a.ts')

describe('callEdits', () => {
  it.each([
    ['claude', 'Edit', { file_path: file, old_string: 'keep\nold', new_string: 'keep\nnew\nmore' }],
    ['opencode', 'edit', { filePath: file, oldString: 'keep\nold', newString: 'keep\nnew\nmore' }],
    ['pi', 'edit', { path: 'src/a.ts', edits: [{ oldText: 'keep\nold', newText: 'keep\nnew\nmore' }] }],
  ])('reads a replaced text off the call: %s', (_cli, name, input) => {
    expect(callEdits(cwd, name, input)).toEqual([{ path: 'src/a.ts', additions: 2, deletions: 1, diff: ' keep\n-old\n+new\n+more' }])
  })

  it.each([
    ['claude', 'Write', { file_path: file, content: 'a\n\nb\n' }],
    ['opencode', 'write', { filePath: file, content: 'a\n\nb\n' }],
    ['pi', 'write', { path: 'src/a.ts', content: 'a\n\nb\n' }],
  ])('reads a written file off the call: %s', (_cli, name, input) => {
    expect(callEdits(cwd, name, input)).toEqual([{ path: 'src/a.ts', additions: 3, deletions: 0, diff: '+a\n+\n+b' }])
  })

  it('takes what the CLI reports of the file over the input', () => {
    const written = { file_path: file, content: 'a\nc\n' }
    expect(callEdits(cwd, 'Write', written, { type: 'update', structuredPatch: [{ oldStart: 1, oldLines: 2, newStart: 1, newLines: 2, lines: [' a', '-b', '+c'] }] }))
      .toEqual([{ path: 'src/a.ts', additions: 1, deletions: 1, diff: '@@ -1,2 +1,2 @@\n a\n-b\n+c' }])
    expect(callEdits(cwd, 'Write', written, { type: 'create', structuredPatch: [] })).toMatchObject([{ additions: 2, deletions: 0 }])
    expect(callEdits(cwd, 'edit', { filePath: file, oldString: 'b', newString: 'c' }, { diff: `Index: ${file}\n===\n--- ${file}\n+++ ${file}\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n\\ No newline at end of file\n` }))
      .toEqual([{ path: 'src/a.ts', additions: 1, deletions: 1, diff: '@@ -1,2 +1,2 @@\n a\n-b\n+c' }])
  })

  it('reads a patch over several files, one moved, one deleted and one outside the checkout', () => {
    const outside = path.resolve('/etc/x.conf')
    const patch = `*** Begin Patch\n*** Update File: src/a.ts\n*** Move to: src/b.ts\n@@ fn\n keep\n-old\n+new\n*** Delete File: gone.ts\n*** Add File: ${outside}\n+x\n*** End Patch`
    for (const [name, input] of [['apply_patch', { command: patch }], ['apply_patch', { patchText: patch }], ['apply_patch', patch]] as const) {
      expect(callEdits(cwd, name, input)).toEqual([
        { path: 'src/b.ts', additions: 1, deletions: 1, diff: '@@ fn\n keep\n-old\n+new' },
        { path: 'gone.ts', additions: 0, deletions: 0, diff: '' },
        { path: outside, additions: 1, deletions: 0, diff: '+x' },
      ])
    }
  })

  it('keeps the start of a long one, and counts all of it', () => {
    const [edit] = callEdits(cwd, 'Write', { file_path: file, content: 'line\n'.repeat(5000) })
    expect(edit).toMatchObject({ additions: 5000, cut: true })
    expect(edit.diff.length).toBeLessThanOrEqual(4000)
  })

  it('says nothing of a tool that edits no file', () => {
    expect(callEdits(cwd, 'Bash', { command: 'echo > a.ts' })).toEqual([])
    expect(callEdits(cwd, 'Read', { file_path: file })).toEqual([])
  })
})
