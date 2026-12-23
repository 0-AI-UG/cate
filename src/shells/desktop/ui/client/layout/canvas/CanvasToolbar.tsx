// The floating canvas toolbar: tools, new panel buttons, keep awake, the
// recent screenshots, zoom, and the minimap pill. It lays out as a
// bottom-centred bar on a wide canvas and collapses to one expandable button
// on a narrow one.

import React, { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { Hand, Map as MapTrifold, Minus, MousePointer2 as Cursor, Plus } from 'lucide-react'
import { ActionBar, ActionBarFlyout, Icon, Tooltip, useActionBarFlyout } from '../../../kernel/interaction'
import { isIconName } from '@kernel/interaction/contract'
import { newPanelActionId } from '@client/host'
import type { AnyPanelDefinition } from '@panels/framework/contract'
import { canvasHost } from './ports'
import { createPanelOnCanvas } from './actions'
import { beginNewPanelDrag } from './newPanelDrag'
import { cornerFromPoint } from './parts/corners'
import { canvasContainerFor } from './parts/dom'
import { useCanvasView, useCanvasViewStore } from './context'
import { CanvasToolbarButton } from './CanvasToolbarButton'
import { canvasToolbarItems, spawnFlyoutFor, subscribeCanvasToolbarItems, subscribeSpawnFlyouts, type CanvasToolbarItem } from './toolbarItems'
import { useCanvasToolbarAction } from './toolbarAction'
import { useCanvasUi } from './uiState'
import { ZOOM_STEP } from './constants'
import Minimap from './Minimap'
import { KeepAwakeButton } from './KeepAwakeButton'
import { ScreenshotsButton } from './ScreenshotsButton'

interface CanvasToolbarProps {
  workspaceId: string
  canvasId: string
  canvasPanelId: string
}

function useToolbarItems(): CanvasToolbarItem[] {
  return useSyncExternalStore(subscribeCanvasToolbarItems, canvasToolbarItems)
}

function DefinitionIcon({ definition, size }: { definition: AnyPanelDefinition; size: number }): React.ReactElement {
  return isIconName(definition.icon) ? <Icon name={definition.icon} size={size} /> : <Plus size={size} />
}

// A new-panel button with drag-to-place: a click opens the placement picker,
// a drag onto a canvas drops the panel there. Resting on it
// shows the type's spawn flyout, when a module registered one.
function SpawnButton({ definition, workspaceId, canvasId, placement }: {
  definition: AnyPanelDefinition
  workspaceId: string
  canvasId: string
  placement: 'top' | 'right'
}): React.ReactElement {
  const flyout = useSyncExternalStore(subscribeSpawnFlyouts, () => spawnFlyoutFor(definition.type))
  const [flyoutShown, setFlyoutShown] = useState(false)
  const menu = useActionBarFlyout({ enabled: !!flyout })

  return (
    <div {...menu.trigger} className="flex shrink-0 items-center rounded-md">
      <CanvasToolbarButton
        onClick={() => {
          menu.close()
          createPanelOnCanvas(workspaceId, canvasId, definition.type)
        }}
        onMouseDown={(e) => { menu.close(); beginNewPanelDrag(e, workspaceId, canvasId, definition.type) }}
        action={newPanelActionId(definition.type)}
        label={`New ${definition.label.toLowerCase()}`}
        tooltipPlacement={placement}
        tooltipSuppressed={menu.open && flyoutShown}
      >
        <DefinitionIcon definition={definition} size={16} />
      </CanvasToolbarButton>
      {flyout && (
        <ActionBarFlyout flyout={menu} bare>
          {/* An inline row in the bar's card; a column of its own beside it. */}
          <div className={menu.vertical ? undefined : 'flex justify-center p-1'}>
            <flyout.Component workspaceId={workspaceId} canvasId={canvasId} side={menu.vertical ? 'left' : 'right'} onClose={menu.close} onShown={setFlyoutShown} />
          </div>
        </ActionBarFlyout>
      )}
    </div>
  )
}

/** The zoom and map card: as wide as its controls closed, as wide as the map open. */
const DOCK_WIDTH_CLOSED = 148
const DOCK_WIDTH_OPEN = 176
const MAP_HEIGHT = 112
/** Bottom offset that centres the 36px toolbar and zoom card on the sidebar's
 *  bottom icon row (32px buttons centred 24px above the window edge). */
const CONTROLS_BOTTOM = 6
/** The window's corner radius, so a card tucked into the bottom-right corner
 *  (the same CONTROLS_BOTTOM from both edges) is concentric with it. */
const WINDOW_RADIUS = 18
const CORNER_CARD_RADIUS = WINDOW_RADIUS - CONTROLS_BOTTOM
/** How far the controls row overlaps the map's faded end: exactly the row's
 *  height, so the map ends where the row does and never hangs past the card. */
const MAP_OVERLAP = 28

function CanvasToolbar({ workspaceId, canvasId, canvasPanelId }: CanvasToolbarProps): React.ReactElement {
  const store = useCanvasViewStore()
  const zoom = useCanvasView((s) => s.zoomLevel)
  const minimapOpen = useCanvasUi((s) => !!s.minimapOpen[canvasId])
  const toggleMinimap = useCanvasUi((s) => s.toggleMinimap)
  const activeTool = useCanvasUi((s) => s.activeTool)
  const setActiveTool = useCanvasUi((s) => s.setActiveTool)
  const minimapCorner = useCanvasUi((s) => s.minimapCorner)
  const extraItems = useToolbarItems()
  const zoomText = `${Math.round(zoom * 100)}%`

  // The creatable types the toolbar offers.
  const spawnable = canvasHost().creatable({ onCanvas: true }).filter((d) => d.creation?.toolbar)

  // Collapse before the centred bar would be clipped or overlap a
  // bottom-corner minimap.
  const horizontalCardRef = useRef<HTMLDivElement>(null)
  const [areaWidth, setAreaWidth] = useState(0)
  const [toolbarWidth, setToolbarWidth] = useState(0)
  const mmBottom = minimapCorner.startsWith('bottom')
  const mmRight = minimapCorner.endsWith('right')

  useEffect(() => {
    const area = canvasContainerFor(canvasId)
    if (!area) return
    const measure = () => setAreaWidth(area.clientWidth)
    const ro = new ResizeObserver(measure)
    ro.observe(area)
    measure()
    return () => ro.disconnect()
  }, [canvasId])

  // Keep the map mounted while the card folds shut, so it collapses as
  // smoothly as it opens instead of emptying first.
  const [mapMounted, setMapMounted] = useState(minimapOpen)
  useEffect(() => {
    if (minimapOpen) { setMapMounted(true); return }
    const timer = setTimeout(() => setMapMounted(false), 260)
    return () => clearTimeout(timer)
  }, [minimapOpen])
  const fade = mmBottom ? 'to bottom' : 'to top'
  const minimapWidth = minimapOpen ? DOCK_WIDTH_OPEN : DOCK_WIDTH_CLOSED
  const bottomLeftInset = mmBottom && !mmRight ? 16 + minimapWidth + 8 : 16
  const bottomRightInset = mmBottom && mmRight ? CONTROLS_BOTTOM + minimapWidth + 8 : 16
  const centeredLeft = (areaWidth - toolbarWidth) / 2
  const centeredRight = centeredLeft + toolbarWidth
  const isHorizontal = areaWidth === 0 || toolbarWidth === 0 || (
    centeredLeft >= bottomLeftInset && centeredRight <= areaWidth - bottomRightInset
  )

  useEffect(() => {
    if (!isHorizontal) return
    const card = horizontalCardRef.current
    if (!card) return
    const measure = () => {
      if (card.isConnected && card.offsetWidth > 0) setToolbarWidth(card.offsetWidth)
    }
    const ro = new ResizeObserver(measure)
    ro.observe(card)
    measure()
    return () => ro.disconnect()
  }, [isHorizontal])

  // Compact mode: the resting button expands the toolbar; an open fly-out
  // keeps it expanded until the menu closes.
  const [pinned, setPinned] = useState(false)
  useCanvasToolbarAction('toggleCanvasToolbar', canvasPanelId, () => {
    if (!isHorizontal) setPinned((value) => !value)
  })
  const [popupOpen, setPopupOpen] = useState(false)
  const expanded = pinned || popupOpen
  const ToolIcon = activeTool === 'hand' ? Hand : Cursor

  const place: 'top' | 'right' = isHorizontal ? 'top' : 'right'
  const divider = <div className={isHorizontal ? 'w-px h-3 bg-surface-5 mx-0.5 shrink-0' : 'h-px w-4 bg-surface-5 my-0.5'} />
  const renderItems = (group: CanvasToolbarItem['group']) => extraItems
    .filter((item) => item.group === group)
    .map((item) => (
      <item.Component
        key={item.id}
        workspaceId={workspaceId}
        canvasId={canvasId}
        canvasPanelId={canvasPanelId}
        tooltipPlacement={place}
      />
    ))

  const spawnButton = (definition: AnyPanelDefinition) => (
    <SpawnButton key={definition.type} definition={definition} workspaceId={workspaceId} canvasId={canvasId} placement={place} />
  )
  // Every tool stays in view. Only the terminal's agents open on hover.
  const items = isHorizontal ? (
    <>
      <CanvasToolbarButton onClick={() => setActiveTool('select')} action="selectTool" label="Select tool" active={activeTool === 'select'} tooltipPlacement={place}>
        <Cursor size={16} />
      </CanvasToolbarButton>
      <CanvasToolbarButton onClick={() => setActiveTool('hand')} action="handTool" label="Hand tool" active={activeTool === 'hand'} tooltipPlacement={place}>
        <Hand size={16} />
      </CanvasToolbarButton>
      {renderItems('tools')}
      {divider}
      {spawnable.map(spawnButton)}
      {renderItems('create')}
      {divider}
      <KeepAwakeButton workspaceId={workspaceId} tooltipPlacement={place} />
      <ScreenshotsButton workspaceId={workspaceId} tooltipPlacement={place} />
    </>
  ) : (
    <>
      <ScreenshotsButton workspaceId={workspaceId} tooltipPlacement={place} />
      <KeepAwakeButton workspaceId={workspaceId} tooltipPlacement={place} />
      {divider}
      <CanvasToolbarButton onClick={() => setActiveTool('select')} action="selectTool" label="Select tool" active={activeTool === 'select'} tooltipPlacement={place}>
        <Cursor size={16} />
      </CanvasToolbarButton>
      <CanvasToolbarButton onClick={() => setActiveTool('hand')} action="handTool" label="Hand tool" active={activeTool === 'hand'} tooltipPlacement={place}>
        <Hand size={16} />
      </CanvasToolbarButton>
      {renderItems('tools')}
      {divider}
      {spawnable.map(spawnButton)}
      {renderItems('create')}
    </>
  )

  // The minimap toggle doubles as a handle: a drag re-docks the pill to the
  // corner the cursor ends in.
  const minimapDidDragRef = useRef(false)
  const handleMinimapHandleMouseDown = (e: React.MouseEvent) => {
    if (e.button !== 0) return
    e.stopPropagation()
    const startX = e.clientX
    const startY = e.clientY
    minimapDidDragRef.current = false
    const rect = canvasContainerFor(canvasId)?.getBoundingClientRect()
      ?? { left: 0, top: 0, width: window.innerWidth, height: window.innerHeight }
    const onMove = (ev: MouseEvent) => {
      if (!minimapDidDragRef.current && Math.hypot(ev.clientX - startX, ev.clientY - startY) < 5) return
      minimapDidDragRef.current = true
      const next = cornerFromPoint(ev.clientX, ev.clientY, rect)
      if (next !== useCanvasUi.getState().minimapCorner) useCanvasUi.getState().setMinimapCorner(next)
    }
    const onUp = () => {
      window.removeEventListener('mousemove', onMove)
      window.removeEventListener('mouseup', onUp)
    }
    window.addEventListener('mousemove', onMove)
    window.addEventListener('mouseup', onUp)
  }
  const handleMinimapToggleClick = () => {
    if (minimapDidDragRef.current) {
      minimapDidDragRef.current = false
      return
    }
    toggleMinimap(canvasId)
  }

  return (
    <>
      {isHorizontal ? (
        <div className="absolute inset-x-0 z-50 flex justify-center pointer-events-none" style={{ bottom: CONTROLS_BOTTOM }}>
          <ActionBar
            cardRef={horizontalCardRef}
            data-onboarding="toolbar"
            onOpenChange={setPopupOpen}
            className="relative shrink-0 w-max pointer-events-auto"
          >
            <div className="flex flex-nowrap items-center gap-0.5 p-1">
              {items}
            </div>
          </ActionBar>
        </div>
      ) : (
        <div className="absolute z-50 pointer-events-none" style={{ right: bottomRightInset, bottom: CONTROLS_BOTTOM }}>
          <div data-onboarding="toolbar" className="relative pointer-events-auto">
            <div
              aria-hidden={!expanded}
              style={{
                visibility: expanded ? 'visible' : 'hidden',
                position: 'absolute',
                bottom: '100%',
                right: 0,
                paddingBottom: 10,
                opacity: expanded ? 1 : 0,
                transform: expanded ? 'translateY(0)' : 'translateY(6px)',
                pointerEvents: expanded ? 'auto' : 'none',
                transition: 'opacity 160ms ease, transform 160ms cubic-bezier(0.16,1,0.3,1)',
              }}
            >
              <ActionBar
                vertical
                onOpenChange={setPopupOpen}
                className="flex flex-col-reverse items-center gap-px p-0.5"
                style={{ maxHeight: 'calc(100vh - 100px)', overflowY: 'auto' }}
              >
                {items}
              </ActionBar>
            </div>
            <Tooltip action="toggleCanvasToolbar" label={pinned ? 'Collapse toolbar' : 'Expand toolbar'} placement="left">
              <button
                type="button"
                onClick={() => setPinned((p) => !p)}
                aria-label="Toolbar"
                aria-expanded={expanded}
                style={{ WebkitTapHighlightColor: 'transparent' }}
                className={`w-7 h-7 flex items-center justify-center rounded-xl bg-surface-1 bar-outline ${expanded ? 'text-primary' : 'text-secondary'} hover:text-primary active:scale-[0.94] focus:outline-none focus-visible:outline-none transition-colors duration-100`}
              >
                <ToolIcon size={16} />
              </button>
            </Tooltip>
          </div>
        </div>
      )}

      {/* One card: zoom controls with the map above (or below, in a top corner)
          them. Closed it is the same width, so it never jumps. */}
      <div
        className="absolute z-50 pointer-events-auto"
        style={{
          ...(mmBottom ? { bottom: CONTROLS_BOTTOM } : { top: '1rem' }),
          ...(mmRight ? { right: mmBottom ? CONTROLS_BOTTOM : '1rem' } : { left: '1rem' }),
          width: minimapWidth,
          transition: 'width 220ms cubic-bezier(0.2, 0.8, 0.2, 1)',
        }}
      >
        <div
          data-testid="minimap-toggle"
          className={`flex ${mmBottom ? 'flex-col' : 'flex-col-reverse'} overflow-hidden bg-surface-1 bar-outline p-1`}
          style={{ borderRadius: mmBottom && mmRight ? CORNER_CARD_RADIUS : 12 }}
        >
          {/* The map is the card's backdrop: it fades out toward the controls and
              blurs progressively behind them, so the buttons stay readable. */}
          <div className="canvas-map" data-open={minimapOpen || undefined}>
            <div className="canvas-map-inner rounded-lg">
              {mapMounted && (
                <div className="relative" style={{ height: MAP_HEIGHT }}>
                  <Minimap workspaceId={workspaceId} fade={fade} />
                </div>
              )}
            </div>
          </div>
          <div className="relative z-10 flex items-center justify-between" style={{ [mmBottom ? 'marginTop' : 'marginBottom']: minimapOpen ? -MAP_OVERLAP : 0, transition: 'margin 220ms cubic-bezier(0.2, 0.8, 0.2, 1)' }}>
            <CanvasToolbarButton onClick={() => { const s = store.getState(); s.moveCamera({ zoom: s.cameraHeading().zoom - ZOOM_STEP }) }} action="zoomOut" label="Zoom out">
              <Minus size={16} />
            </CanvasToolbarButton>
            <Tooltip action="zoomReset" label="Reset zoom" placement="top">
              <button
                type="button"
                onClick={() => store.getState().moveCamera({ zoom: 1 })}
                aria-label="Reset zoom"
                style={{ WebkitTapHighlightColor: 'transparent' }}
                className="text-[11px] tabular-nums text-muted hover:text-primary min-w-[40px] text-center select-none rounded-lg bg-transparent hover:bg-hover-strong cursor-pointer h-7 px-1.5 focus:outline-none focus-visible:outline-none transition-colors duration-100"
              >
                {zoomText}
              </button>
            </Tooltip>
            <CanvasToolbarButton onClick={() => { const s = store.getState(); s.moveCamera({ zoom: s.cameraHeading().zoom + ZOOM_STEP }) }} action="zoomIn" label="Zoom in">
              <Plus size={16} />
            </CanvasToolbarButton>
            <div className="w-px h-3 bg-surface-5 mx-0.5 shrink-0" />
            {/* The map toggle doubles as a handle: a drag re-docks the card to the corner the cursor ends in. */}
            <Tooltip action="toggleMinimap" label={`${minimapOpen ? 'Hide' : 'Show'} minimap`}>
              <button
                type="button"
                onMouseDown={handleMinimapHandleMouseDown}
                onClick={handleMinimapToggleClick}
                aria-label={minimapOpen ? 'Hide minimap' : 'Show minimap'}
                aria-pressed={minimapOpen}
                style={{ WebkitTapHighlightColor: 'transparent' }}
                className={`h-7 w-7 shrink-0 flex items-center justify-center rounded-lg hover:bg-hover-strong hover:text-primary active:scale-[0.94] focus:outline-none focus-visible:outline-none transition-colors duration-100 ${minimapOpen ? 'bg-hover-strong text-primary' : 'text-muted'}`}
              >
                <MapTrifold size={16} />
              </button>
            </Tooltip>
          </div>
        </div>
      </div>
    </>
  )
}

export default React.memo(CanvasToolbar)
