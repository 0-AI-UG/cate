// The sidebar frame: the workspace list; resizable, hideable, with the
// repository / usage / settings buttons (they open modals), connecting a device
// (with several machines it is in each one's menu), What's New and
// the update button at the bottom. Window controls (macOS traffic lights) inset its header.

import React, { useRef, useState } from 'react'
import { ChartNoAxesCombined, GitPullRequest, Settings as Gear, FileText, Smartphone, type LucideIcon } from 'lucide-react'
import { CateLogo, Splitter, IconButton } from '../../kernel/interaction'
import type { ActionId } from '@kernel/interaction/contract'
import { UpdateButton } from '../chrome/UpdateButton'
import { useWhatsNewPending } from '../chrome/WhatsNew'
import { SidebarToggleIcon, useWindowControlsInset } from '../chrome/chrome'
import { hasOverlay, useOverlaysVersion } from '../overlays'
import { THIS_MACHINE } from '@client/machines'
import { useMachineList } from '../../client/machines'
import { clientApp } from '../app'
import { useUIStore } from '../state/uiStore'
import { WorkspaceList } from './WorkspaceList'

export interface SidebarProps {
  defaultWidth?: number
  minWidth?: number
  maxWidth?: number
  /** Overlay views with a sidebar button, besides settings. A button shows
   *  once its view is registered (`registerOverlay`). */
  overlayButtons?: readonly SidebarOverlayButton[]
}

export interface SidebarOverlayButton {
  view: string
  label: string
  action?: ActionId
  icon: LucideIcon
}

const DEFAULT_OVERLAY_BUTTONS: readonly SidebarOverlayButton[] = [
  { view: 'pullRequests', label: 'Repository', action: 'openRepository', icon: GitPullRequest },
  { view: 'usage', label: 'Usage', action: 'openUsage', icon: ChartNoAxesCombined },
]

export function Sidebar({ defaultWidth = 280, minWidth = 220, maxWidth = 400, overlayButtons = DEFAULT_OVERLAY_BUTTONS }: SidebarProps): JSX.Element {
  const hidden = useUIStore((s) => s.sidebarHidden)
  const settingsOpen = useUIStore((s) => s.overlay?.view === 'settings')
  const onlyThis = useMachineList(clientApp().machines).machines.length === 1
  const controlsInset = useWindowControlsInset()
  const whatsNew = useWhatsNewPending()
  useOverlaysVersion()
  const [width, setWidth] = useState(defaultWidth)
  const [resizing, setResizing] = useState(false)
  const startWidthRef = useRef(0)

  const hideButton = (
    <IconButton
      label="Hide sidebar"
      action="toggleSidebar"
      size={24}
      tone="muted"
      style={{ WebkitAppRegion: 'no-drag' } as React.CSSProperties}
      onClick={() => useUIStore.getState().setSidebarHidden(true)}
    >
      <SidebarToggleIcon filled={hidden} />
    </IconButton>
  )

  const ui = useUIStore.getState
  const utilities = (
    <div className="absolute bottom-0 inset-x-0 z-10 flex items-center gap-1 px-2 pb-2 pt-16 pointer-events-none">
      {/* The list scrolls behind and fades out toward the top, no hard edge.
          Only the buttons take the pointer, so rows behind the fade stay usable. */}
      <div
        aria-hidden
        className="absolute inset-0 -z-10 pointer-events-none"
        style={{
          background: 'linear-gradient(to top, var(--surface-1) 0%, color-mix(in srgb, var(--surface-1) 90%, transparent) 30%, color-mix(in srgb, var(--surface-1) 55%, transparent) 55%, color-mix(in srgb, var(--surface-1) 20%, transparent) 80%, transparent 100%)',
          maskImage: 'linear-gradient(to top, black 0%, black 35%, rgba(0,0,0,0.6) 60%, rgba(0,0,0,0.2) 85%, transparent 100%)',
          WebkitMaskImage: 'linear-gradient(to top, black 0%, black 35%, rgba(0,0,0,0.6) 60%, rgba(0,0,0,0.2) 85%, transparent 100%)',
        }}
      />
      {overlayButtons.filter((b) => hasOverlay(b.view)).map(({ view, label, action, icon: ButtonIcon }) => (
        <IconButton
          key={view}
          label={label}
          action={action}
          tooltipPlacement="top"
          size={24}
          tone="muted"
          onClick={() => ui().openOverlay({ view })}
          className="pointer-events-auto"
        >
          <ButtonIcon size={16} className="pointer-events-none" />
        </IconButton>
      ))}
      {onlyThis && (
        <IconButton
          label="Connect a Device"
          action="connectDevice"
          tooltipPlacement="top"
          size={24}
          tone="muted"
          onClick={() => ui().openConnectDevice(THIS_MACHINE)}
          className="pointer-events-auto"
          data-onboarding="connect-device"
        >
          <Smartphone size={16} className="pointer-events-none" />
        </IconButton>
      )}
      <IconButton
        label="Settings"
        action="openSettings"
        tooltipPlacement="top"
        size={24}
        tone="muted"
        aria-pressed={settingsOpen}
        onClick={() => ui().toggleSettings()}
        className="pointer-events-auto"
      >
        <Gear size={16} className="pointer-events-none" />
      </IconButton>
      <div className="ml-auto flex items-center gap-1 pointer-events-auto">
        <IconButton
          label="What's New"
          action="whatsNew"
          tooltipPlacement="top"
          size={24}
          tone={whatsNew.pending ? 'accent' : 'muted'}
          onClick={whatsNew.open}
        >
          <FileText size={16} className="pointer-events-none" />
        </IconButton>
        <UpdateButton />
      </div>
    </div>
  )

  const sidebarWidth = hidden ? 0 : width

  return (
    <div
      data-app-sidebar="left"
      data-sidebar-scrollarea
      className={`flex-shrink-0 relative flex flex-row h-full select-none overflow-hidden ${resizing ? '' : 'transition-[width] duration-200 ease-in-out'} ${
        sidebarWidth === 0 ? '' : 'border-r border-subtle'
      }`}
      style={{ width: sidebarWidth, backgroundColor: 'var(--surface-1)' }}
    >
      {/* Drag strip beside the window controls. */}
      <div
        className={`absolute top-0 left-0 right-0 h-[36px] ${controlsInset > 0 ? '' : 'pointer-events-none'}`}
        style={(controlsInset > 0 ? { WebkitAppRegion: 'drag' } : {}) as React.CSSProperties}
      />
      <div className="flex-1 min-w-0 flex flex-col h-full overflow-hidden relative">
        <div className="flex-1 min-h-0 overflow-hidden relative">
          <div className="absolute inset-0 animate-sidebar-view-in">
            <WorkspaceList
              headerTitle={<CateLogo size={88} className="h-7 w-auto text-primary" aria-label="Cate" />}
              // The toggle sits where the collapsed sidebar's reopen button does.
              headerLeadingAction={<div style={{ marginLeft: (controlsInset || 8) - 12 }}>{hideButton}</div>}
            />
          </div>
        </div>
        {utilities}
      </div>
      <Splitter
        orientation="vertical"
        label="Resize sidebar"
        value={{ now: width, min: minWidth, max: maxWidth }}
        className="absolute top-0 right-0 h-full w-px z-10"
        onResizeStart={() => { startWidthRef.current = width; setResizing(true) }}
        onResize={(offset) => setWidth(Math.min(maxWidth, Math.max(minWidth, startWidthRef.current + offset)))}
        onResizeEnd={() => setResizing(false)}
      />
    </div>
  )
}
