// What the relation UI needs from other modules, installed by the client
// shell: a native menu, the agent transport of an execution panel, and an
// unsaved text panel for previews. Inert defaults keep it renderable.

import type { ContextMenuItem, ContextMenuOptions } from '@kernel/interaction/contract'
import type { PanelRecord } from '@workspace/document/contract'

export interface RelationContextTransport {
  /** When context last went with the panel's prompt (epoch ms). */
  sentAt?: number
  pending?: boolean
  /** Context cannot reach the agent: a short label and why. */
  blocked?: { label: string; reason: string }
}

export interface RelationUiPort {
  /** The client's menu (`ClientUi.showContextMenu`); resolves the picked id. */
  showMenu(items: ContextMenuItem[], options?: ContextMenuOptions): Promise<string | null>
  /** React hook: how the panel's running agent takes relation context, or
   *  null when no agent runs there (the toggle then hides). */
  useContextTransport(workspaceId: string, panel: PanelRecord): RelationContextTransport | null
  /** The context the panel's relation graph makes, exactly as it is sent. */
  previewContext(workspaceId: string, panelId: string): Promise<string | null>
  pasteReference(workspaceId: string, panelId: string, text: string): void
  openTextPreview(request: { workspaceId: string; sourcePanelId: string; title: string; content: string }): Promise<unknown>
}

const PASS_THROUGH: RelationContextTransport = {}

const DEFAULT_PORT: RelationUiPort = {
  showMenu: async () => null,
  useContextTransport: () => PASS_THROUGH,
  previewContext: async () => null,
  pasteReference: () => {},
  openTextPreview: async () => null,
}

let port: RelationUiPort = DEFAULT_PORT

export function installRelationUiPort(next: Partial<RelationUiPort> | null): void {
  port = next ? { ...DEFAULT_PORT, ...next } : DEFAULT_PORT
}

export function relationUiPort(): RelationUiPort {
  return port
}
