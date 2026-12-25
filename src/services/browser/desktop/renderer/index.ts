// services/browser desktop side, in the renderer: the page bridge (preload),
// page operations on this client's guests, and the workspace partitions the
// desktop shell fills for its webviews.

import type { BrowserPageBridge } from '../../contract'
import { createLocalDownloads, type LocalDownloads } from './localDownloads'

export type { DownloadOwner, LocalDownloads } from './localDownloads'

let bridge: BrowserPageBridge | null = null
let downloads: LocalDownloads | null = null

/** The desktop shell installs its page bridge (preload); other shells none. */
export function installBrowserPageBridge(next: BrowserPageBridge | null): void {
  bridge = next
  downloads = null
}

export function browserPageBridge(): BrowserPageBridge | null {
  return bridge
}

/** The downloads this client's webviews made, while a bridge is installed;
 *  followed from the first browser view that asks. */
export function browserLocalDownloads(): LocalDownloads | null {
  if (!downloads && bridge) downloads = createLocalDownloads(bridge)
  return downloads
}

/** The shell's partitions: null for a workspace whose partition is not
 *  prepared yet, and a signal when that changes. */
export interface BrowserPartitionSource {
  partition(workspaceId: string): string | null
  subscribe(listener: () => void): () => void
}

let source: BrowserPartitionSource | null = null
const listeners = new Set<() => void>()
let stopSource: (() => void) | null = null

/** The shell names each workspace's partition (`workspacePartition`), since
 *  it knows the machine behind a workspace and routes that partition through
 *  the workspace's loopback proxy. */
export function installBrowserPartitions(next: BrowserPartitionSource | null): void {
  stopSource?.()
  source = next
  const notify = () => { for (const listener of [...listeners]) listener() }
  stopSource = next ? next.subscribe(notify) : null
  notify()
}

/** The workspace's partition, or null while the shell prepares it. */
export function browserPartition(workspaceId: string): string | null {
  return source?.partition(workspaceId) ?? null
}

export function subscribeBrowserPartitions(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export { createPageOps, type PageOps, type PageOpsDeps, type PageOpTarget } from './pageOps'
