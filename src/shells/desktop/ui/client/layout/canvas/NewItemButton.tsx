// Canvas items from the toolbar: one button for all of them, which shows them
// while the pointer rests on it. A note or an area the person then places as a
// panel, an area around the selection when there is one; what other
// modules add (the skills) opens in the popup.

import React, { useSyncExternalStore } from 'react'
import { SquareDashed, StickyNote } from 'lucide-react'
import { ActionBarFlyout, ActionBarMenu, useActionBarFlyout } from '../../../kernel/interaction'
import { CanvasToolbarButton } from './CanvasToolbarButton'
import { useCanvasView, useCanvasViewStore } from './context'
import { addCanvasArea, addCanvasNote, areaGoesAround } from './items/create'
import { useCanvasToolbarAction, type CanvasToolbarAction } from './toolbarAction'
import { canvasNewItemViews, subscribeNewItemViews } from './toolbarItems'

const LABEL = 'Notes, areas and skills'

export function NewItemButton({ workspaceId, canvasId, canvasPanelId, tooltipPlacement = 'top' }: {
  workspaceId: string
  canvasId: string
  canvasPanelId: string
  tooltipPlacement?: 'top' | 'right'
}): React.ReactElement {
  const store = useCanvasViewStore()
  const around = useCanvasView(areaGoesAround)
  const views = useSyncExternalStore(subscribeNewItemViews, canvasNewItemViews)
  const flyout = useActionBarFlyout()
  return (
    // Pressing the button keeps the focus, and so the digits, in the open list.
    <div {...flyout.trigger} className="flex shrink-0" onMouseDown={(e) => { if (flyout.open) e.preventDefault() }}>
      {views.map(({ id, action }) => <ViewShortcut key={id} action={action} canvasPanelId={canvasPanelId} onOpen={() => flyout.showView(id)} />)}
      <CanvasToolbarButton
        label={LABEL}
        active={flyout.open}
        aria-expanded={flyout.open}
        aria-haspopup="menu"
        onClick={flyout.show}
        tooltipPlacement={tooltipPlacement}
        tooltipSuppressed={flyout.open}
      >
        <StickyNote size={16} />
      </CanvasToolbarButton>
      <ActionBarFlyout flyout={flyout} width={236}>
        <ActionBarMenu
          flyout={flyout}
          label={LABEL}
          views={views.map(({ Component, ...view }) => ({
            ...view,
            render: ({ pin }) => <Component workspaceId={workspaceId} canvasId={canvasId} pin={pin} onClose={flyout.close} />,
          }))}
          entries={[
            { id: 'note', label: 'Note', action: 'newNote', icon: <StickyNote size={14} className="shrink-0 text-muted" /> },
            { id: 'area', label: around ? 'Area around selection' : 'Area', action: 'newArea', icon: <SquareDashed size={14} className="shrink-0 text-muted" /> },
          ]}
          onPick={(id) => {
            flyout.close()
            if (id === 'note') addCanvasNote(workspaceId, canvasId, store)
            else addCanvasArea(workspaceId, canvasId, store)
          }}
        />
      </ActionBarFlyout>
    </div>
  )
}

function ViewShortcut({ action, canvasPanelId, onOpen }: { action: CanvasToolbarAction; canvasPanelId: string; onOpen: () => void }): null {
  useCanvasToolbarAction(action, canvasPanelId, onOpen)
  return null
}
