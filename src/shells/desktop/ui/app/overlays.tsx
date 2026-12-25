// Application overlays: modals over the workspace (settings, what's new,
// pull requests, usage). ui/app renders settings and What's New;
// modules register their own views here, and `openOverlay({ view })` shows one.
//
// `ClientOverlays` is what a window mounts once: the overlay on screen, the
// command palette, the dialogs that open workspaces and connect computers and
// devices (and ssh's sign-in prompts), the trust question, the welcome notice, the tour
// and the update dialogs.

import { useSyncExternalStore, type ComponentType } from 'react'
import { WorkspaceTrustDialog } from './workspace/opening'
import { CommandPalette } from './palette/CommandPalette'
import { ConnectDeviceDialog } from './pairing/ConnectDeviceDialog'
import { ConnectComputerDialog } from './remote/ConnectComputerDialog'
import { MachineFolderDialog } from './remote/MachineFolderDialog'
import { MachinePromptDialog } from './remote/MachinePromptDialog'
import { OpenWorkspaceDialog } from './remote/OpenWorkspaceDialog'
import { WHATS_NEW_VIEW, WhatsNewOverlay } from './chrome/WhatsNew'
import { SettingsWindow } from './settings/SettingsWindow'
import { WelcomeDialog } from './dialogs/WelcomeDialog'
import { UpdateReadyDialog } from './dialogs/UpdateReadyDialog'
import { OnboardingTour } from './onboarding/OnboardingTour'
import { useUIStore } from './state/uiStore'
import { ContextMenuHost, MessageDialogHost } from '../kernel/interaction'
import { useShownWorkspaceId } from './state/windowContent'

export interface OverlayViewProps {
  workspaceId: string | null
  section?: string
  /** The machine asked for (`OverlayRequest`). */
  machine?: string
  onClose: () => void
}

const views = new Map<string, ComponentType<OverlayViewProps>>([['settings', SettingsWindow], [WHATS_NEW_VIEW, WhatsNewOverlay]])
const listeners = new Set<() => void>()
let version = 0

export function registerOverlay(view: string, component: ComponentType<OverlayViewProps>): () => void {
  views.set(view, component)
  version++
  for (const l of [...listeners]) l()
  return () => {
    if (views.get(view) !== component) return
    views.delete(view)
    version++
    for (const l of [...listeners]) l()
  }
}

export function hasOverlay(view: string): boolean {
  return views.has(view)
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function useOverlaysVersion(): number {
  return useSyncExternalStore(subscribe, () => version)
}

/** The overlay on screen, if any. */
export function OverlayHost(): JSX.Element | null {
  useOverlaysVersion()
  const overlay = useUIStore((s) => s.overlay)
  const workspaceId = useShownWorkspaceId()
  const View = overlay ? views.get(overlay.view) : undefined
  if (!overlay || !View) return null
  return <View workspaceId={workspaceId} section={overlay.section} machine={overlay.machine} onClose={() => useUIStore.getState().closeOverlay()} />
}

export interface ClientOverlaysProps {
  /** First-run notices and the tour; only the main window shows them. */
  firstRun?: boolean
}

export function ClientOverlays({ firstRun = true }: ClientOverlaysProps): JSX.Element {
  return (
    <>
      <OverlayHost />
      <ContextMenuHost />
      <MessageDialogHost />
      <CommandPalette />
      <OpenWorkspaceDialog />
      <ConnectComputerDialog />
      <MachineFolderDialog />
      <ConnectDeviceDialog />
      <MachinePromptDialog />
      <WorkspaceTrustDialog />
      {firstRun && (
        <>
          <WelcomeDialog />
          <OnboardingTour />
        </>
      )}
      <UpdateReadyDialog />
    </>
  )
}
