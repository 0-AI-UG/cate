// The `workspaces` capability, on the machine's channel. A workspace itself
// is served on a channel of its own, opened by its id.

import { defineCapability, method, stream, type DeviceInfo } from '@kernel/rpc/contract'

/** How long a client waits for a workspace to answer its hello: one that is
 *  not open answers once it is, which takes long in a large folder. */
export const WORKSPACE_OPEN_TIMEOUT_MS = 60_000

/** A kind of running work. */
export type WorkKind = 'agents' | 'commands'

/** One piece of running work: an agent in a turn, or a program in a
 *  terminal other than its shell. */
export interface RunningWork {
  kind: WorkKind
  /** The panel title, or the program's name. */
  label: string
  panelId?: string
}

export interface WorkspaceEntry {
  id: string
  /** Canonical root folder. */
  root: string
  name: string
  open: boolean
  /** Epoch ms; 0 when it was never open. */
  lastOpenedAt: number
  /** What runs in it now. */
  work: RunningWork[]
  /** The devices in it now, each once. */
  devices: DeviceInfo[]
}

/** What happens once every connection of the caller's device is gone. */
export interface LeaveOutcome {
  /** The workspace (or one of them) closes, once its agents are done: no other
   *  device is in it and nothing else keeps it (`createKeepRunning`). */
  stops: boolean
  /** Names of the other devices in it now. */
  otherDevices: string[]
  /** The commands that end with it; agents finish first. */
  work: RunningWork[]
}

/** The folders in a folder of the machine. */
export interface FolderListing {
  /** Absolute. */
  path: string
  dirs: string[]
}

export const workspacesCapability = defineCapability('workspaces', {
  methods: {
    /** Lists the folder as a workspace; one listed already keeps its entry.
     *  Fails `rejected` for a folder that overlaps an open workspace
     *  (`nestedRefusalOf`). */
    add: method<{ root: string }, { id: string }>({ mutates: true }),
    rename: method<{ id: string; name: string }, void>({ mutates: true }),
    /** Takes it off the list; its data stays on disk. Fails `dirty` while it
     *  is open, unless `stop` closes it first. */
    remove: method<{ id: string; stop?: boolean }, void>({ mutates: true }),
    /** Closes it for everyone and ends everything it runs. */
    close: method<{ id: string }, void>({ mutates: true }),
    /** What leaving the workspace would do, or without `id` leaving the
     *  machine, so a client can warn before it does. */
    whenLeft: method<{ id?: string }, LeaveOutcome>(),
    /** To pick a folder on the machine. An empty path or `~` is the home
     *  folder; relative paths are under it. */
    listFolders: method<{ path: string }, FolderListing>(),
    /** Creates the folder and its parents; answers its absolute path. */
    createFolder: method<{ path: string }, { path: string }>({ mutates: true }),
  },
  streams: {
    /** The whole list, now and after every change. */
    watch: stream<void, WorkspaceEntry[]>(),
  },
})

declare module '@kernel/rpc/contract' {
  interface MachineCapabilityRegistry {
    workspaces: typeof workspacesCapability
  }
}
