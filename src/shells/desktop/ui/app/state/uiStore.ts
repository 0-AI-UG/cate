// Transient UI state of one client window: which workspace it shows, the
// command palette, the application overlay (settings, usage, ...), the
// sidebar, and the dialogs that open workspaces and connect machines and
// devices. Canvas tools, the worktree lens and relation editing belong to
// their own modules.

import { create } from 'zustand'
import { desktopPort } from '../desktop'

export interface OverlayRequest {
  /** A registered overlay view: 'settings' or one a module registers. */
  view: string
  /** A section inside it (a settings page id, a tab). */
  section?: string
  /** The machine whose settings show (its key); default: the shown
   *  workspace's. */
  machine?: string
}

export interface UIState {
  /** The workspace this window shows; null on the welcome screen. */
  selectedWorkspaceId: string | null
  commandPaletteOpen: boolean
  overlay: OverlayRequest | null
  sidebarHidden: boolean
  /** "Open…": the picker of workspaces and folders. */
  openDialogOpen: boolean
  /** The page shows the picker itself (the welcome page): "Open…" goes to
   *  that one instead of a popover. */
  pickerOnPage: boolean
  /** The machine whose folders the folder dialog shows. */
  folderMachine: string | null
  /** "Connect to a Computer": what it starts with, while it is open. */
  connectComputer: ConnectComputerRequest | null
  /** The machine "Connect a Device" is about. */
  connectDevice: string | null
  /** The workspace whose sidebar row is editing its name. */
  renamingWorkspaceId: string | null
}

export interface ConnectComputerRequest {
  /** A pairing code or link to fill in (an opened pairing link). */
  code?: string
  /** The name of the machine to pair with again. */
  computer?: string
}

export interface UIActions {
  setSelectedWorkspace(workspaceId: string | null): void
  setCommandPaletteOpen(open: boolean): void
  openOverlay(request: OverlayRequest): void
  closeOverlay(): void
  openSettings(section?: string, machine?: string): void
  toggleSettings(): void
  setSidebarHidden(hidden: boolean): void
  toggleSidebar(): void
  /** "Open Workspace…": the workspace picker over what the window shows,
   *  which changes only once something opens. */
  openWorkspacePicker(): void
  closeWorkspacePicker(): void
  setPickerOnPage(shown: boolean): void
  openFolderDialog(machine: string | null): void
  openConnectComputer(request?: ConnectComputerRequest): void
  closeConnectComputer(): void
  openConnectDevice(machine: string | null): void
  renameWorkspace(workspaceId: string | null): void
}

export type UIStore = UIState & UIActions

export const INITIAL_UI_STATE: UIState = {
  selectedWorkspaceId: null,
  commandPaletteOpen: false,
  overlay: null,
  sidebarHidden: false,
  openDialogOpen: false,
  pickerOnPage: false,
  folderMachine: null,
  connectComputer: null,
  connectDevice: null,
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
  openSettings: (section, machine) => get().openOverlay({ view: 'settings', ...(section ? { section } : {}), ...(machine ? { machine } : {}) }),
  toggleSettings() {
    if (get().overlay?.view === 'settings') get().closeOverlay()
    else get().openSettings()
  },
  setSidebarHidden: (sidebarHidden) => set({ sidebarHidden }),
  toggleSidebar: () => set((s) => ({ sidebarHidden: !s.sidebarHidden })),
  openWorkspacePicker: () => set({ openDialogOpen: true, overlay: null }),
  closeWorkspacePicker: () => set({ openDialogOpen: false }),
  setPickerOnPage: (pickerOnPage) => set({ pickerOnPage }),
  openFolderDialog: (folderMachine) => set({ folderMachine }),
  openConnectComputer: (request = {}) => set({ connectComputer: request, openDialogOpen: false, folderMachine: null, overlay: null }),
  closeConnectComputer: () => set({ connectComputer: null }),
  openConnectDevice: (connectDevice) => set({ connectDevice }),
  renameWorkspace: (renamingWorkspaceId) => set({ renamingWorkspaceId }),
}))

export const selectedWorkspaceId = (): string | null => useUIStore.getState().selectedWorkspaceId
