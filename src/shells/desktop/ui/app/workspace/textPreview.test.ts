import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { installCanvasTargetPicker, registerPanelDefinitions } from '@client/host'
import { setRuntimeResolver } from '@kernel/rpc/client'
import type { RuntimeProxy } from '@kernel/rpc/contract'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { MAIN_WINDOW, placementOf } from '@workspace/document/contract'
import { add, attachTestWorkspace, buildDocument, type TestWorkspace } from '../../../../../test/clientWorkspace'
import { openTextPreview } from './textPreview'

const dock = { windowId: MAIN_WINDOW }
const canvas = add('canvas', { to: 'window', ...dock }, 'canvas', { canvasId: 'canvas-id' })
const request = { workspaceId: 'ws', sourcePanelId: 'terminal', title: 'Connected panel context.md', content: '## Connected panels\n\n- Editor\n' }
const sessionOp = vi.fn(async () => undefined)
let workspace: TestWorkspace
let uninstall: () => void

beforeEach(() => {
  registerPanelDefinitions(PANEL_DEFINITIONS)
  sessionOp.mockClear()
  uninstall = setRuntimeResolver(() => ({ session: { op: sessionOp } }) as unknown as RuntimeProxy)
})

afterEach(() => {
  installCanvasTargetPicker(null)
  workspace?.detach()
  uninstall?.()
})

it('opens an untitled editor beside the docked terminal and hands its session the exact context', async () => {
  workspace = attachTestWorkspace('ws', buildDocument([add('terminal', { to: 'window', ...dock }, 'terminal')]))
  const id = await openTextPreview(request)
  expect(id).toBeTruthy()
  const doc = workspace.confirmed()
  expect(doc.panels[id!]).toMatchObject({ type: 'editor', title: request.title, fields: {} })
  expect(placementOf(doc, id!)).toMatchObject({ kind: 'window', ...dock, index: 1 })
  expect(workspace.layouts.layoutOf(MAIN_WINDOW)).toMatchObject({ kind: 'stack', panels: ['terminal', id] })
  expect(sessionOp).toHaveBeenCalledWith({ panelId: id, op: { kind: 'setText', text: request.content } })
})

it('asks for placement on the terminal’s canvas and creates nothing when cancelled', async () => {
  const size = { width: 400, height: 300 }
  workspace = attachTestWorkspace('ws', buildDocument([canvas, add('terminal', {
    to: 'canvas', canvasId: 'canvas-id', nodeId: 'node', stackId: 'source', rect: { origin: { x: 0, y: 0 }, size },
  }, 'terminal')]))
  const pick = vi.fn().mockResolvedValueOnce(null).mockResolvedValueOnce({ kind: 'new', point: { x: 480, y: 0 }, size })
  installCanvasTargetPicker({ pick })
  expect(await openTextPreview(request)).toBeNull()
  expect(Object.keys(workspace.confirmed().panels)).toHaveLength(2)
  expect(sessionOp).not.toHaveBeenCalled()
  const id = await openTextPreview(request)
  expect(pick).toHaveBeenLastCalledWith(expect.objectContaining({ canvasId: 'canvas-id', sourcePanelId: 'terminal', panelType: 'editor' }))
  expect(placementOf(workspace.confirmed(), id!)).toMatchObject({ kind: 'node', dock: { canvasId: 'canvas-id' } })
})
