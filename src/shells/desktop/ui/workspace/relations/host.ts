// What the relation UI reads and writes, installed by the client
// (ui/client/layout/canvas): the workspace documents, the setting it
// uses, the panel kinds it offers, the placeholder and panel creation. This module sits below
// the client layer, so everything arrives through here.

import { createContext, createElement, useCallback, useContext, useSyncExternalStore, type ReactNode } from 'react'
import type { Point, Size } from '@workspace/canvas/contract'
import type { DocBatch, DocChange, PlaceTarget, WorkspaceDocument } from '@workspace/document/contract'
import type { RelationRole } from '@workspace/relations/contract'

export interface RelationDocument {
  getSnapshot(): WorkspaceDocument
  subscribe(listener: () => void): () => void
  propose(change: DocChange | DocBatch): { ok: boolean }
}

/** The panel type facts the relation UI needs (a panel definition fits). */
export interface RelationPanelKind {
  type: string
  label: string
  icon: string
  defaultSize: Size
  canLiveOnCanvas: boolean
  relation?: RelationRole
}

export interface RelationUiHost {
  /** The workspace's document mirror, null while it is not open. */
  document(workspaceId: string): RelationDocument | null
  /** Fires when documents open or close. */
  subscribeDocuments(listener: () => void): () => void
  /** Workspace setting `panelRelationsEnabled`; null while not open. */
  relationsEnabled(workspaceId: string): { get(): boolean; subscribe(listener: () => void): () => void } | null
  definitions(): readonly RelationPanelKind[]
  /** The placeholder a connection dropped on empty canvas opens, which
   *  becomes the type the user picks (client/host's `placeholderDefinition`
   *  on a canvas). */
  placeholder(): RelationPanelKind | undefined
  /** Creates a panel of `type` placed at `at`; returns its id or null. */
  createPanel(workspaceId: string, type: string, options: { at: PlaceTarget; worktreeId?: string }): string | null
}

const noSubscribe = () => () => {}

const NO_HOST: RelationUiHost = {
  document: () => null,
  subscribeDocuments: noSubscribe,
  relationsEnabled: () => null,
  definitions: () => [],
  placeholder: () => undefined,
  createPanel: () => null,
}

let host: RelationUiHost = NO_HOST
const hostListeners = new Set<() => void>()

export function installRelationUiHost(next: RelationUiHost | null): void {
  host = next ?? NO_HOST
  for (const listener of [...hostListeners]) listener()
}

export function relationUiHost(): RelationUiHost {
  return host
}

function subscribeHost(listener: () => void): () => void {
  hostListeners.add(listener)
  return () => { hostListeners.delete(listener) }
}

// --- Reads --------------------------------------------------------------------

/** A panel type's relation role, from its definition. */
export function relationRoleOf(type: string): RelationRole | undefined {
  return host.definitions().find((definition) => definition.type === type)?.relation
}

export function relationsEnabled(workspaceId: string): boolean {
  return host.relationsEnabled(workspaceId)?.get() ?? true
}

const EMPTY_PANELS: WorkspaceDocument['panels'] = {}
const EMPTY_CANVASES: WorkspaceDocument['canvases'] = {}
const EMPTY_RELATIONS: WorkspaceDocument['relations'] = {}

/** Subscribes to a workspace's document and to documents and hosts coming
 *  and going, rebinding as they do. */
function useDocumentValue<T>(workspaceId: string, read: (doc: WorkspaceDocument | null) => T): T {
  const subscribe = useCallback((listener: () => void) => {
    let stopDoc: () => void = () => {}
    const bind = () => {
      stopDoc()
      stopDoc = host.document(workspaceId)?.subscribe(listener) ?? (() => {})
    }
    bind()
    let stopDocs = host.subscribeDocuments(() => { bind(); listener() })
    const stopHost = subscribeHost(() => {
      stopDocs()
      stopDocs = host.subscribeDocuments(() => { bind(); listener() })
      bind()
      listener()
    })
    return () => { stopHost(); stopDocs(); stopDoc() }
  }, [workspaceId])
  return useSyncExternalStore(subscribe, () => read(host.document(workspaceId)?.getSnapshot() ?? null))
}

/** One panel's type, re-read as the document changes. */
export function useRelationPanelType(workspaceId: string, panelId: string): string | undefined {
  return useDocumentValue(workspaceId, (doc) => doc?.panels[panelId]?.type)
}

export function useRelationPanels(workspaceId: string): WorkspaceDocument['panels'] {
  return useDocumentValue(workspaceId, (doc) => doc?.panels ?? EMPTY_PANELS)
}

export function useRelationMap(workspaceId: string): WorkspaceDocument['relations'] {
  return useDocumentValue(workspaceId, (doc) => doc?.relations ?? EMPTY_RELATIONS)
}

export function useRelationCanvases(workspaceId: string): WorkspaceDocument['canvases'] {
  return useDocumentValue(workspaceId, (doc) => doc?.canvases ?? EMPTY_CANVASES)
}

export function useRelationsEnabled(workspaceId: string): boolean {
  const subscribe = useCallback((listener: () => void) => {
    let stop: () => void = () => {}
    const bind = () => {
      stop()
      stop = host.relationsEnabled(workspaceId)?.subscribe(listener) ?? (() => {})
    }
    bind()
    const stopDocs = host.subscribeDocuments(() => { bind(); listener() })
    const stopHost = subscribeHost(() => { bind(); listener() })
    return () => { stopHost(); stopDocs(); stop() }
  }, [workspaceId])
  return useSyncExternalStore(subscribe, () => relationsEnabled(workspaceId))
}

// --- The canvas the UI is drawn on --------------------------------------------

/** What the relation UI reads from the canvas it is drawn on (the canvas
 *  view store fits). */
export interface RelationCanvas {
  getState(): {
    zoomLevel: number
    viewportOffset: Point
    nodeForPanel(panelId: string): string | null
    placeTarget(size: Size, options?: { position?: Point; exact?: boolean }): PlaceTarget
    selectNodes(ids: readonly string[], additive?: boolean): void
    focusNode(nodeId: string): void
    /** Outlines nodes through the canvas's emphasis (the node draws it). */
    setNodeEmphasis(source: string, kind: 'dropTarget', nodeIds: readonly string[]): void
  }
}

const RelationCanvasContext = createContext<RelationCanvas | null>(null)

export function RelationCanvasProvider({ canvas, children }: { canvas: RelationCanvas | null; children?: ReactNode }) {
  return createElement(RelationCanvasContext.Provider, { value: canvas }, children)
}

export function useRelationCanvas(): RelationCanvas | null {
  return useContext(RelationCanvasContext)
}
