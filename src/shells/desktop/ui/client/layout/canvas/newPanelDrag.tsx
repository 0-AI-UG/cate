// Dragging a new panel out of a toolbar or menu: the drag layer shows it at the
// size it gets, and it opens where it is dropped.

import type React from 'react'
import { isIconName } from '@kernel/interaction/contract'
import { Icon } from '../../../kernel/interaction'
import { beginDrag } from '../drag'
import { createPanelOnCanvas, type CanvasCreateOptions } from './actions'
import { panelDefinition } from './ports'

/** Starts it from a press, for a click that stays one until the pointer moves. */
export function beginNewPanelDrag(e: React.MouseEvent, workspaceId: string, canvasId: string, type: string, options: CanvasCreateOptions = {}): void {
  const definition = panelDefinition(type)
  if (!definition?.canLiveOnCanvas) return
  beginDrag(e, {
    kind: 'new',
    workspaceId,
    canvasId,
    thing: {
      label: definition.label,
      icon: isIconName(definition.icon) && <Icon name={definition.icon} size={11} />,
      size: definition.defaultSize,
      drop: (at) => { createPanelOnCanvas(workspaceId, at.canvasId, type, { ...options, position: at.origin }) },
    },
  })
}
