import { describe, expect, it, vi } from 'vitest'
import { storedShortcut } from '@kernel/interaction/contract'
import { createDocument, applyOp, MAIN_WINDOW, type DocChange, type PanelRecord, type WorkspaceDocument } from '@workspace/document/contract'
import type { AnyPanelDefinition } from '@panels/framework/contract'
import { pairedComputer, thisComputer, workspaceEntry } from '../../../../../test/fakeClientApp'
import { commandItems, panelItems, workspaceItems, type CommandSources } from './items'

const def = (type: string, extra: Partial<AnyPanelDefinition> = {}) =>
  ({ type, label: type[0].toUpperCase() + type.slice(1), icon: 'terminal', requires: [], navigable: true, ...extra }) as AnyPanelDefinition

const record = (id: string, type: string, title = ''): PanelRecord => ({ id, type, title, fields: {} } as PanelRecord)

function build(changes: DocChange[]): WorkspaceDocument {
  let doc = createDocument()
  for (const change of changes) {
    const result = applyOp(doc, change)
    if (result.error) throw new Error(result.error.message)
    doc = result.doc
  }
  return doc
}

const sources = (over: Partial<CommandSources> = {}): CommandSources => ({
  actions: [],
  runAction: vi.fn(),
  inWorktree: [],
  worktrees: [],
  create: vi.fn(),
  ...over,
})

const terminalAction = { id: 'panel.new.terminal', spec: { title: 'New Terminal', icon: 'terminal' as const } }
const settingsAction = { id: 'openSettings', spec: { title: 'Settings…' } }

describe('commandItems', () => {
  it('lists the available actions with their key and runs them', () => {
    const src = sources({
      actions: [terminalAction, settingsAction],
    })
    const items = commandItems(src, '')
    expect(items.map((i) => [i.title, i.action, i.icon])).toEqual([['New Terminal', 'panel.new.terminal', 'terminal'], ['Settings…', 'openSettings', null]])
    items[0].run()
    expect(src.runAction).toHaveBeenCalledWith('panel.new.terminal')
  })

  it('leaves out actions kept from the palette', () => {
    const items = commandItems(sources({
      actions: [
        { id: 'navigateUp', spec: { title: 'Navigate Up', palette: false } },
        { id: 'panel.browser.reload', spec: { title: 'Browser: Reload', keyHint: storedShortcut('r', { command: true }) } },
      ],
    }), '')
    expect(items.map((i) => i.id)).toEqual(['panel.browser.reload'])
  })

  it('filters by title', () => {
    expect(commandItems(sources({ actions: [terminalAction, settingsAction] }), 'settings').map((i) => i.id)).toEqual(['openSettings'])
  })

  it('offers each worktree for a type created in a checkout, when there are several', () => {
    const worktrees = [{ id: 'a', path: '/repo', label: 'repo (primary)' }, { id: 'b', path: '/wt/feat', label: 'feat' }]
    const src = sources({ inWorktree: [def('terminal')], worktrees })
    const items = commandItems(src, 'feat')
    expect(items.map((i) => i.title)).toEqual(['New Terminal in feat'])
    items[0].run()
    expect(src.create).toHaveBeenCalledWith('terminal', { worktreeId: 'b', cwd: '/wt/feat' })
    expect(commandItems(sources({ inWorktree: [def('terminal')], worktrees: worktrees.slice(0, 1) }), '')).toEqual([])
  })
})

describe('workspaceItems', () => {
  const entries = [workspaceEntry('this/cate', { root: '/a/cate' }), workspaceEntry('paired:abc/site')]
  const one = { machines: [thisComputer], entries: entries.slice(0, 1) }
  const several = { machines: [thisComputer, pairedComputer('abc', 'Studio')], entries }
  it('marks the current workspace and matches name or root', () => {
    expect(workspaceItems(several, 'paired:abc/site', '').map((i) => i.current)).toEqual([false, true])
    expect(workspaceItems(several, null, '/a/').map((i) => i.id)).toEqual(['this/cate'])
  })
  it('names the computer of a workspace on another one', () => {
    expect(workspaceItems(one, null, '')[0].detail).toBe('/a/cate')
    expect(workspaceItems(several, null, '')[1].detail).toContain('Studio')
  })
})

describe('panelItems', () => {
  const definitions: Record<string, AnyPanelDefinition> = {
    terminal: def('terminal', { describe: () => 'zsh' }),
    canvas: def('canvas', { navigable: false, icon: 'grid' }),
    browser: def('browser', { icon: 'globe' }),
  }
  const lookup = (type: string) => definitions[type]
  const doc = build([
    { kind: 'addPanel', record: record('t1', 'terminal', 'Shell'), at: { to: 'window', windowId: MAIN_WINDOW } },
    { kind: 'addPanel', record: { ...record('c1', 'canvas', 'Canvas'), canvasId: 'cv1' }, at: { to: 'window', windowId: MAIN_WINDOW } },
    {
      kind: 'addPanel',
      record: record('b1', 'browser', 'Docs'),
      at: { to: 'window', windowId: 'w2' },
    },
  ])

  it('lists navigable panels, this window first, others labelled', () => {
    const items = panelItems(doc, MAIN_WINDOW, lookup, '')
    expect(items.map((i) => [i.panelId, i.secondary, i.otherWindow])).toEqual([
      ['t1', 'zsh', false],
      ['b1', 'Other window', true],
    ])
  })

  it('matches by title', () => {
    expect(panelItems(doc, MAIN_WINDOW, lookup, 'docs').map((i) => i.panelId)).toEqual(['b1'])
  })

  it('treats the main window as elsewhere when rendering a detached window', () => {
    expect(panelItems(doc, 'w2', lookup, '').map((i) => [i.panelId, i.otherWindow])).toEqual([['b1', false], ['t1', true]])
  })
})
