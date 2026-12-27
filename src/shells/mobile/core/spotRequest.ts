// A panel another one opens (a tapped link, a file) gets its spot from the
// person, as on every client (`client/host`'s panel targeting). On the phone
// the choice waits in the state (`spotRequest`) while the app shows the
// canvas's map, until it answers `canvas.answerSpot`. The phone's links only
// ever ask for a new panel, so no existing one is offered.

import { makeRoom, newId, panelDefinition, type CanvasTargetPicker, type CanvasTargetChoice } from '@client/host'
import type { MobileSpot, MobileSpotRequest } from '../contract'

export interface MobileSpots extends CanvasTargetPicker {
  request(): MobileSpotRequest | null
  /** The person's spot, or null to open nothing. A request no longer asked is
   *  ignored. */
  answer(id: string, spot: MobileSpot | null): void
  subscribe(listener: () => void): () => void
}

export function createMobileSpots(): MobileSpots {
  let pending: { request: MobileSpotRequest; canvasId: string; resolve(choice: CanvasTargetChoice | null): void } | null = null
  const listeners = new Set<() => void>()
  const notify = () => { for (const listener of [...listeners]) listener() }
  const settle = (spot: MobileSpot | null) => {
    const current = pending
    pending = null
    if (!current) return
    if (!spot) return current.resolve(null)
    makeRoom(current.request.workspaceId, current.canvasId, spot.grows)
    const { x, y, width, height } = spot.rect
    current.resolve({ kind: 'new', point: { x, y }, size: { width, height } })
  }
  return {
    pick({ workspaceId, canvasId, canvasPanelId, panelType, availability, sourcePanelId }) {
      const definition = panelDefinition(panelType)
      if (!definition || availability === 'existing') return Promise.resolve(null)
      // A newer question cancels a pending one.
      settle(null)
      return new Promise((resolve) => {
        const request: MobileSpotRequest = {
          id: newId(),
          workspaceId,
          canvasPanelId,
          panelType,
          label: definition.label,
          icon: definition.icon,
          ...(sourcePanelId ? { sourcePanelId } : {}),
        }
        pending = { request, canvasId, resolve }
        notify()
      })
    },
    request: () => pending?.request ?? null,
    answer(id, spot) {
      if (pending?.request.id !== id) return
      settle(spot)
      notify()
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
}
