import { describe, expect, it } from 'vitest'
import { FILE_REFS_MIME } from '@workspace/files/contract'
import { isFileDrag, isOsFileDrag } from './droppedEntries'

const drag = (...types: string[]) => ({ dataTransfer: { types } })

describe('what a drag carries', () => {
  it('tells OS files from Cate file refs, and either from other drags', () => {
    expect(isOsFileDrag(drag('Files'))).toBe(true)
    expect(isOsFileDrag(drag(FILE_REFS_MIME))).toBe(false)
    expect(isFileDrag(drag('Files'))).toBe(true)
    expect(isFileDrag(drag(FILE_REFS_MIME))).toBe(true)
    expect(isFileDrag(drag('text/plain'))).toBe(false)
    expect(isFileDrag({ dataTransfer: null })).toBe(false)
  })
})
