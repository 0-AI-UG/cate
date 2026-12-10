// Transient UI state of one client window: which workspace it shows, the
// command palette, the application overlay (settings, skills, ...), the
// sidebar, and the dialogs that open, join and share workspaces. Canvas tools, the worktree lens and relation editing belong to
// their own modules.

import { create } from 'zustand'
import type { Machine } from '@runtime/daemon/contract'
import { desktopPort } from '../desktop'

export interface OverlayRequest {
  /** A registered overlay view: 'settings' or one a module registers. */
  view: string
  /** A section inside it (a settings page id, a tab). */
  section?: string
}

export interface UIState {
  /** The workspace this window shows; null on the welcome screen. */
  selectedWorkspaceId: string | null
  commandPaletteOpen: boolean
  overlay: OverlayRequest | null
  sidebarHidden: boolean
  /** Inline joining in the workspace picker, with optional prefilled code. */
  joinRequest: JoinRequest | null
  /** "Open…": the picker of machines and workspaces. */
  openDialogOpen: boolean
  /** The page shows the picker itself (the welcome page): "Open…" goes to
   *  that one instead of a popover. */
  pickerOnPage: boolean
  /** The machine whose folder dialog is open. */
  machineFolder: Machine | null
  /** The workspace "Share" shows. */
  shareWorkspaceId: string | null
  /** The workspace whose sidebar row is editing its name. */
  renamingWorkspaceId: string | null
}

export interface JoinRequest {
  /** A pairing code or link to fill in (an opened pairing link). */
  code?: string
  /** The machine whose code to type (pairing again with a known one). */
  machine?: string
}

export interface UIActions {
  setSelectedWorkspace(workspaceId: string | null): void
  setCommandPaletteOpen(open: boolean): void
  openOverlay(request: OverlayRequest): void
  closeOverlay(): void
  openSettings(section?: string): void
  toggleSettings(): void
  setSidebarHidden(hidden: boolean): void
  toggleSidebar(): void
  openJoinInput(request?: JoinRequest): void
  closeJoinInput(): void
  /** "Open Workspace…": the workspace picker over what the window shows,
   *  which changes only once something opens. */
  openWorkspacePicker(): void
  closeWorkspacePicker(): void
  setPickerOnPage(shown: boolean): void
  openMachineFolder(machine: Machine | null): void
  /** Shows Share for a workspace (null closes it), its invite code shown if asked. */
  openShare(workspaceId: string | null): void
  renameWorkspace(workspaceId: string | null): void
}

export type UIStore = UIState & UIActions

export const INITIAL_UI_STATE: UIState = {
  selectedWorkspaceId: null,
  commandPaletteOpen: false,
  overlay: null,
  sidebarHidden: false,
  joinRequest: null,
  openDialogOpen: false,
  pickerOnPage: false,
  machineFolder: null,
  shareWorkspaceId: null,
  renamingWorkspaceId: null,
}

export const useUIStore = create<UIStore>((set, get) => ({
  ...INITIAL_UI_STATE,
  setSelectedWorkspace: (selectedWorkspaceId) => set({ selectedWorkspaceId }),
  setCommandPaletteOpen: (commandPaletteOpen) => set({ commandPaletteOpen }),
  openOverlay(request) {
    // A detached window has no room for an overlay; the main window shows it.
    if (desktopPort()?.showOverlayInMainWindow?.(request)) return
    set({ overlay: request })
  },
  closeOverlay: () => set({ overlay: null }),
  openSettings: (section) => get().openOverlay({ view: 'settings', ...(section ? { section } : {}) }),
  toggleSettings() {
    if (get().overlay?.view === 'settings') get().closeOverlay()
    else get().openSettings()
  },
  setSidebarHidden: (sidebarHidden) => set({ sidebarHidden }),
  toggleSidebar: () => set((s) => ({ sidebarHidden: !s.sidebarHidden })),
  // Opening or joining leaves Settings. Joining expands inline in the picker;
  // machine folders use their own dialog.
  openJoinInput: (request = {}) => set({ joinRequest: request, openDialogOpen: !get().pickerOnPage, machineFolder: null, overlay: null }),
  closeJoinInput: () => set({ joinRequest: null }),
  openWorkspacePicker: () => set({ openDialogOpen: true, overlay: null }),
  closeWorkspacePicker: () => set({ openDialogOpen: false, joinRequest: null }),
  setPickerOnPage: (pickerOnPage) => set({ pickerOnPage }),
  openMachineFolder: (machineFolder) => set({ machineFolder }),
  openShare: (shareWorkspaceId) => set({ shareWorkspaceId }),
  renameWorkspace: (renamingWorkspaceId) => set({ renamingWorkspaceId }),
}))

export const selectedWorkspaceId = (): string | null => useUIStore.getState().selectedWorkspaceId
