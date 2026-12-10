import { describe, expect, it } from 'vitest'
import { panelDefinition } from '@panels/definitions'
import { connectedPanelIds, panelReference } from './graph'

describe('panel connections', () => {
  it('lists every direct connection from either endpoint, once', () => {
    const relations = [
      { id: 'ab', fromPanelId: 'a', toPanelId: 'b' },
      { id: 'ca', fromPanelId: 'c', toPanelId: 'a' },
      { id: 'bc', fromPanelId: 'b', toPanelId: 'c' },
      { id: 'bd', fromPanelId: 'b', toPanelId: 'd' },
    ]
    expect(connectedPanelIds('a', relations)).toEqual(['b', 'c'])
    expect(connectedPanelIds('missing', relations)).toEqual([])
  })

  it('identifies an editor by title, ID and file path without embedding terminal controls', () => {
    const panel = { id: 'editor-1', type: 'editor' as const, title: 'Draft\r\n', fields: { filePath: '/repo/.cate/tmp/draft.md' } }
    expect(panelReference(panel, (type) => panelDefinition(type)?.relation)).toBe(
      '"Draft\\r\\n" (editor, panel editor-1, "/repo/.cate/tmp/draft.md")',
    )
  })
})
