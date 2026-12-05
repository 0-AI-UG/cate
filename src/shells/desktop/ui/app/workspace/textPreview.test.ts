import { stat } from 'node:fs/promises'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { installCanvasTargetPicker, registerPanelDefinitions } from '@client/host'
import { setRuntimeResolver } from '@kernel/rpc/client'
import type { RuntimeProxy } from '@kernel/rpc/contract'
import { PANEL_DEFINITIONS } from '@panels/definitions'
import { MAIN_WINDOW, placementOf } from '@workspace/document/contract'
import { makeWorkspace } from '@workspace/files/testing.test-helpers'
import { add, attachTestWorkspace, buildDocument, type TestWorkspace } from '../../../../../test/clientWorkspace'
import { openTextPreview } from './textPreview'

const dock = { windowId: MAIN_WINDOW }
const canvas = add('canvas', { to: 'stack', dock, stackId: 'main' }, 'canvas', { canvasId: 'canvas-id' })
const request = { workspaceId: 'ws', sourcePanelId: 'terminal', title: 'Connected panel context.md', content: '## Connected panels\n\n- Editor\n' }
let runtime: Awaited<ReturnType<typeof makeWorkspace>>
let workspace: TestWorkspace
let uninstall: () => void

beforeEach(async () => {
  registerPanelDefinitions(PANEL_DEFINITIONS)
  runtime = await makeWorkspace()
  const { file } = await runtime.connect()
  uninstall = setRuntimeResolver(() => ({ file, workspace: { info: async () => ({ root: runtime.root }) } }) as RuntimeProxy)
})

afterEach(async () => {
  installCanvasTargetPicker(null)
  workspace?.detach()
  uninstall?.()
  await runtime?.dispose()
})

it('opens the exact context in an unsaved editor beside the docked terminal', async () => {
  workspace = attachTestWorkspace('ws', buildDocument([add('terminal', { to: 'stack', dock, stackId: 'main' }, 'terminal')]))
  const id = await openTextPreview(request)
  expect(id).toBeTruthy()
  const doc = workspace.confirmed()
  expect(doc.panels[id!]).toMatchObject({ type: 'editor', title: request.title })
  expect(placementOf(doc, id!)).toMatchObject({ dock, stackId: 'main', index: 1 })
  const file = doc.panels[id!].fields.filePath as string
  const buffer = await runtime.files.buffers.open(file)
  try {
    expect(buffer.text.toString()).toBe(request.content)
    expect(buffer.state().dirty).toBe(true)
    await expect(stat(file)).rejects.toMatchObject({ code: 'ENOENT' })
  } finally {
    buffer.close()
  }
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
  expect(runtime.files.buffers.openPaths()).toEqual([])
  const id = await openTextPreview(request)
  expect(pick).toHaveBeenLastCalledWith(expect.objectContaining({ canvasId: 'canvas-id', sourcePanelId: 'terminal', panelType: 'editor' }))
  expect(placementOf(workspace.confirmed(), id!)?.dock).toMatchObject({ canvasId: 'canvas-id' })
})
