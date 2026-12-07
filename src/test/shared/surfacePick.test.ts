// A surface becomes every creatable panel type in place (the pick in its
// view: one `replacePanel` under the surface's id). The runtime swaps the
// session; a view of the panel only ever sees snapshots of its record's type,
// though the channel briefly still holds the surface session's.

import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { creatableDefinitions, sessionSnapshot } from '@client/host'
import { surfaceReplacement } from '@panels/definitions'
import type { PanelType } from '@workspace/document/contract'
import { startSharedWorkspace, until, type SharedWorkspace } from '../sharedWorkspace'

let ws: SharedWorkspace
beforeEach(async () => { ws = await startSharedWorkspace() })
afterEach(async () => { await ws?.stop() })

describe.skipIf(process.platform === 'win32')('shared workspace: picking a surface', () => {
  it('every creatable type starts its own session under the surface id', async () => {
    const c = await ws.join('P', 'local', ['canvas', 'windows', 'webview', 'pageDriver'])
    const types = creatableDefinitions().map((definition) => definition.type as PanelType)
    expect(types).toEqual(expect.arrayContaining(['terminal', 'editor', 'browser', 'review', 'canvas']))
    for (const type of types) {
      const id = c.createPanel('surface')
      await until(() => (c.document.isSynced() && c.document.getSnapshot().panels[id] ? true : undefined), 5_000, `${type}: surface added`)
      // Held as the panel's view holds it: one channel across the pick.
      const handle = c.connection.subscribeSession(id)
      try {
        await until(() => sessionSnapshot(handle, 'surface') ?? undefined, 5_000, `${type}: surface session`)
        // What a view of the record's type would be handed, and whose it is.
        const shown: { type: string; snapshot: unknown }[] = []
        const look = () => {
          const current = c.document.getSnapshot().panels[id]?.type
          if (!current) return
          const snapshot = sessionSnapshot(handle, current)
          if (snapshot) shown.push({ type: current, snapshot: handle.getSnapshot()?.subject })
        }
        const offSession = handle.subscribe(look)
        const offDocument = c.document.subscribe(look)
        try {
          const replacement = surfaceReplacement(c.document.getSnapshot(), id, type)
          expect(replacement, type).not.toBeNull()
          expect(c.document.propose({ kind: 'replacePanel', record: replacement! })).toMatchObject({ ok: true })
          // The optimistic record changes type before the runtime answers.
          expect(c.document.getSnapshot().panels[id]?.type).toBe(type)
          expect(sessionSnapshot(handle, type)).toBeNull()
          await until(() => sessionSnapshot(handle, type) ?? undefined, 15_000, `${type}: its session`)
        } finally {
          offSession()
          offDocument()
        }
        expect(handle.getSnapshot()?.subject).toBe(type)
        expect(ws.daemon.workspace.document.get().panels[id]?.type).toBe(type)
        expect(shown.length).toBeGreaterThan(0)
        expect(shown.every((seen) => seen.type === type && seen.snapshot === type)).toBe(true)
      } finally {
        handle.release()
      }
    }
  }, 90_000)
})
