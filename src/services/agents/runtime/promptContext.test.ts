import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { PanelRecord, PanelRelation } from '@workspace/document/contract'
import { panelDefinition } from '@panels/definitions'
import { createPromptContext, type AgentsDocument, type AreaNotes, type PromptContext } from './promptContext'
import type { RelationContextMode } from '@workspace/relations/contract'

const relationRole = (type: string) => panelDefinition(type)?.relation

let areaNotes: AreaNotes[] = []

function fakeDocument(panels: PanelRecord[], relations: PanelRelation[]) {
  const modes = new Map<string, RelationContextMode>()
  const document: AgentsDocument = {
    panel: (id) => panels.find((panel) => panel.id === id),
    panels: () => panels,
    relations: () => relations,
    areaNotes: (id) => id === 'source' ? areaNotes : [],
    worktreePath: () => undefined,
    setRelationContextMode: (id, mode) => {
      modes.set(id, mode)
      const record = panels.find((panel) => panel.id === id)
      if (record) record.fields = { ...record.fields, relationContextMode: mode }
    },
    setTitleFromAgent: () => {},
    onChange: () => () => {},
  }
  return { document, modes }
}

let enabled = true
let modes: Map<string, RelationContextMode>
let setMode: AgentsDocument['setRelationContextMode']
let context: PromptContext

beforeEach(() => {
  enabled = true
  areaNotes = []
  const fake = fakeDocument([
    { id: 'source', type: 'terminal', title: 'Agent', fields: {} },
    { id: 'browser', type: 'browser', title: 'Browser', fields: {} },
  ], [{ id: 'relation', fromPanelId: 'source', toPanelId: 'browser' }])
  modes = fake.modes
  setMode = fake.document.setRelationContextMode
  fake.document.setRelationContextMode('source', 'once')
  modes.clear()
  context = createPromptContext({ document: fake.document, relationsEnabled: () => enabled, relationRole })
})

describe('one-shot panel relation context', () => {
  it('disarms context after returning it once', () => {
    expect(context.consume('source')).toContain('Browser')
    expect(modes.get('source')).toBe('off')
    expect(context.peek('source')).toBeNull()
  })

  it('stamps and announces each send that carried context', () => {
    const sent = vi.fn()
    context.onSent(sent)
    expect(context.sentAt('source')).toBeUndefined()
    context.consume('source')
    expect(context.sentAt('source')).toEqual(expect.any(Number))
    expect(sent).toHaveBeenCalledWith('source')
    context.consume('source')
    expect(sent).toHaveBeenCalledTimes(1)
  })

  it('does not change the toggle when there is no context to consume', () => {
    expect(context.consume('browser')).toBeNull()
    expect(modes.get('browser')).toBeUndefined()
  })

  it('keeps always-on context armed after a send', () => {
    setMode('source', 'always')
    expect(context.consume('source')).toContain('Browser')
    expect(modes.get('source')).toBe('always')
    expect(context.peek('source')).toContain('Browser')
  })

  it('does not return context when the receiving agent has it turned off', () => {
    setMode('source', 'off')
    expect(context.consume('source')).toBeNull()
    expect(modes.get('source')).toBe('off')
  })

  it('does not return or consume context when panel relations are disabled', () => {
    enabled = false
    expect(context.consume('source')).toBeNull()
    expect(modes.get('source')).toBeUndefined()
  })
})


describe('automatic relation context', () => {
  function automatic() {
    const panels: PanelRecord[] = [
      { id: 'source', type: 'terminal', title: 'Agent', fields: {} },
      { id: 'browser', type: 'browser', title: 'Browser', fields: {} },
      { id: 'other', type: 'terminal', title: 'Other', fields: {} },
    ]
    const relations: PanelRelation[] = [{ id: 'r', fromPanelId: 'source', toPanelId: 'browser' }]
    const { document, modes } = fakeDocument(panels, relations)
    const context = createPromptContext({ document, relationsEnabled: () => enabled, relationRole })
    return { context, document, modes, panels, relations }
  }

  it('tells how to work with connected terminals only when one is connected', () => {
    const { context, relations } = automatic()
    expect(context.peek('source')).not.toContain('cate agent')
    relations.push({ id: 's', fromPanelId: 'source', toPanelId: 'other' })
    expect(context.peek('source')).toContain('cate agent start --panel <panel>')
  })

  it('sends once per unchanged set of connections and re-arms after reset', () => {
    const { context, modes } = automatic()
    expect(context.peek('source')).toContain('Browser')
    expect(context.peek('source')).toContain('Browser') // previews do not consume
    expect(context.consume('source')).toContain('Browser')
    expect(context.peek('source')).toBeNull()
    expect(modes.size).toBe(0) // delivery never changes Auto to Off
    context.reset('source')
    expect(context.peek('source')).toContain('Browser')
  })

  it('resends changed references, ignoring geometry and unrelated changes', () => {
    const { context, panels, relations } = automatic()
    relations.push({ id: 's', fromPanelId: 'source', toPanelId: 'other' })
    expect(context.consume('source')).toBe([
      '<cate-connected-panels>',
      'Panels connected from your panel. A nested panel is connected from the panel above it.',
      '- "Browser" (browser, panel browser)',
      '- "Other" (terminal, panel other)',
      'To work with a connected terminal: cate agent list shows the agents running; prompt one with cate agent send <panel>, start one in an idle terminal with cate agent start --panel <panel> <prompt>.',
      '</cate-connected-panels>',
    ].join('\n'))
    relations[0].waypoint = { x: 20, y: 30 }
    panels.push({ id: 'unrelated', type: 'editor', title: 'Unrelated', fields: {} })
    expect(context.peek('source')).toBeNull()
    panels[1].title = 'New browser'
    expect(context.peek('source')).toContain('New browser')
  })

  it('sends the graph from the panel up to and including the next terminals', () => {
    const { context, panels, relations } = automatic()
    panels.push(
      { id: 'draft', type: 'editor', title: 'Draft', fields: { filePath: '/repo/draft.md' } },
      { id: 'beyond', type: 'browser', title: 'Beyond', fields: {} },
    )
    relations.push(
      { id: 'bd', fromPanelId: 'browser', toPanelId: 'draft' },
      { id: 'do', fromPanelId: 'draft', toPanelId: 'other' },
      { id: 'ob', fromPanelId: 'other', toPanelId: 'beyond' },
      { id: 'db', fromPanelId: 'draft', toPanelId: 'browser' },
    )
    expect(context.peek('source')).toBe([
      '<cate-connected-panels>',
      'Panels connected from your panel. A nested panel is connected from the panel above it.',
      '- "Browser" (browser, panel browser)',
      '  - "Draft" (editor, panel draft, "/repo/draft.md")',
      '    - "Other" (terminal, panel other)',
      '    - "Browser" (browser, panel browser) (listed above)',
      'To work with a connected terminal: cate agent list shows the agents running; prompt one with cate agent send <panel>, start one in an idle terminal with cate agent start --panel <panel> <prompt>.',
      '</cate-connected-panels>',
    ].join('\n'))
  })

  it('sends nothing to a panel that is only the target of relations', () => {
    const { context, relations } = automatic()
    relations.splice(0, 1, { id: 'r', fromPanelId: 'other', toPanelId: 'source' })
    expect(context.peek('source')).toBeNull()
    expect(context.peek('other')).toContain('"Agent" (terminal, panel source)')
  })

  it('previews the context whatever the mode and what was delivered', () => {
    const { context, document } = automatic()
    context.consume('source')
    expect(context.peek('source')).toBeNull()
    expect(context.preview('source')).toContain('Browser')
    document.setRelationContextMode('source', 'off')
    expect(context.preview('source')).toContain('Browser')
    expect(context.preview('browser')).toBeNull()
  })

  it('reports no connected panels when the last relation is removed, then sends new connections', () => {
    const { context, relations } = automatic()
    context.consume('source')
    const relation = relations.pop()!
    expect(context.consume('source')).toContain('No panels are connected')
    expect(context.peek('source')).toBeNull()
    relations.push(relation)
    expect(context.peek('source')).toContain('Browser')
  })

  it('keeps explicit Off across resets and edits and isolates delivery per panel', () => {
    const { context, document, panels, relations } = automatic()
    relations.push({ id: 'other', fromPanelId: 'other', toPanelId: 'browser' })
    context.consume('source')
    expect(context.peek('other')).toContain('Browser')
    document.setRelationContextMode('source', 'off')
    context.reset('source')
    panels[1].title = 'Changed'
    expect(context.peek('source')).toBeNull()
    document.setRelationContextMode('source', 'auto')
    expect(context.peek('source')).toContain('Changed')
  })
})

describe('area notes', () => {
  beforeEach(() => { setMode('source', 'auto') })

  it('sends the notes of the panel areas with the connected panels', () => {
    areaNotes = [{ title: 'API', notes: [{ text: 'Use pnpm\nnot npm', author: 'Anna' }, { text: 'Keep the v1 routes' }] }]
    const text = context.consume('source')!
    expect(text).toContain('<cate-connected-panels>')
    expect(text).toContain('<cate-area-notes>')
    expect(text).toContain('Area "API":\n- (Anna) Use pnpm\n  not npm\n- Keep the v1 routes')
    expect(context.peek('source')).toBeNull()
    areaNotes = [{ title: 'API', notes: [{ text: 'Keep the v2 routes' }] }]
    expect(context.peek('source')).toContain('Keep the v2 routes')
  })

  it('sends area notes when relations are off or there are none', () => {
    enabled = false
    areaNotes = [{ title: '', notes: [{ text: 'Ship it' }] }]
    const text = context.consume('source')!
    expect(text).not.toContain('<cate-connected-panels>')
    expect(text).toContain('Area "Untitled":\n- Ship it')
  })

  it('stays silent when the agent has context turned off', () => {
    setMode('source', 'off')
    areaNotes = [{ title: 'API', notes: [{ text: 'x' }] }]
    expect(context.peek('source')).toBeNull()
  })
})
