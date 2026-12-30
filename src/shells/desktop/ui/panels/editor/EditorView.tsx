// The editor view: renders the session snapshot, binds Monaco to the file's
// buffer, and asks its user before destructive ops (switching away from or
// closing unsaved edits, where to Save As).

import { lazy, Suspense, useCallback, useEffect, useRef, useState, type CSSProperties } from 'react'
import { ChevronRight, Copy, Folders, Github, PanelLeftClose, PanelLeftOpen, Search } from 'lucide-react'
import { workspaceFor } from '@kernel/rpc/client'
import type { PanelRecord } from '@workspace/document/contract'
import { isRpcError } from '@kernel/rpc/contract'
import { ContentLoading, PanelCenteredState, Tooltip, getActiveTheme, isMacKeyboard, panelMayTakeFocus, subscribeTheme, IconButton } from '../../kernel/interaction'
import { clientUi, errorMessage, shortcutRegistry } from '@kernel/interaction'
import { clientStateFor, documentStoreFor } from '@client/document'
import { useWorkspaceRoot } from '../../client/connections'
import { useClientState, useDocument, usePanelView } from '../../client/document'
import { onPanelShortcut, panelTypeOpening } from '@client/host'
import { type PanelViewProps } from '../../client/host/views'
import { getDocumentType, pathDisplayName, relativeDisplayPath } from '@workspace/files/contract'
import { recordRecentFile } from '@workspace/files/client'
import { useFileViewsHost } from '../../workspace/files'
// Also brings the `vcs` capability into the runtime proxy's type.
import { canPreview, editorModeOf, isEditorDraft, type EditorMode, type EditorModeChoice, type EditorOp, type EditorSnapshot } from '@panels/editor/contract'
import { useBufferText, useTextContent } from './bufferText'
import { ConflictBanner, type ConflictAction } from './ConflictBanner'
import { confirmUnsaved, save, saveAs } from './editorActions'
import { CODE_FONT } from '../../kernel/codeFont'
import { MarkdownPreview } from './MarkdownPreview'
import { MergeView } from './MergeView'
import { NavigationSidebar } from './NavigationSidebar'
import { isHtmlFile, openFileInBrowser } from './openInBrowser'
import type { monaco } from './monacoSetup'

const FilePreview = lazy(() => import('./FilePreview'))
// Monaco takes longest to load: on its own, so the first file's panel does not
// wait for it, and from the start, so it comes along with the file.
const loadCodeEditor = () => import('./CodeEditor')
void loadCodeEditor().catch(() => { /* fails where it renders */ })
const CodeEditor = lazy(loadCodeEditor)

function revealLine(editor: monaco.editor.IStandaloneCodeEditor, line: number, column?: number | null): void {
  try {
    editor.revealLineInCenter(line)
    editor.setPosition({ lineNumber: line, column: column ?? 1 })
    editor.focus()
  } catch { /* a line beyond the end */ }
}

/** What the panel's record says of its file before the session's first
 *  snapshot: the panel shows its bar and files at once, and only the file's
 *  own place waits. */
function useWaitingSnapshot(workspaceId: string, record: PanelRecord): EditorSnapshot {
  const root = useWorkspaceRoot(workspaceId)
  const worktree = useDocument(workspaceId, (doc) => (record.worktreeId ? doc.worktrees[record.worktreeId]?.path : undefined))
  const filePath = typeof record.fields.filePath === 'string' && record.fields.filePath ? record.fields.filePath : null
  return {
    filePath,
    checkout: worktree ?? (root || null),
    draft: isEditorDraft(filePath ?? undefined),
    documentType: filePath ? getDocumentType(filePath) : null,
    dirty: false,
    conflict: null,
    merging: false,
    connectedDraft: null,
    loading: true,
    error: null,
    reveal: null,
  }
}

type Reveal = { line: number; column?: number | null }

export default function EditorView({ workspaceId, panelId, record, send: sendOp, snapshot, visible, focused }: PanelViewProps<EditorSnapshot, EditorOp>) {
  const send = sendOp as (op: EditorOp) => Promise<unknown>
  const font = CODE_FONT
  const fileViews = useFileViewsHost()
  const editorRef = useRef<monaco.editor.IStandaloneCodeEditor | null>(null)
  const pendingReveal = useRef<Reveal | null>(null)
  const [sidebar, setSidebar] = usePanelView(workspaceId, panelId, 'sidebar', { visible: record.fields.hideTree !== true, view: 'explorer' as 'explorer' | 'search' })
  const [appliedReveal, setAppliedReveal] = usePanelView<number | null>(workspaceId, panelId, 'appliedReveal', null)
  const [focusSearch, setFocusSearch] = useState(0)
  const [background, setBackground] = useState(() => getActiveTheme().editor.colors?.['editor.background'] ?? 'var(--surface-1)')

  const waiting = useWaitingSnapshot(workspaceId, record)
  const shown = snapshot ?? waiting
  const filePath = shown.filePath
  const isDraft = snapshot?.draft
  // The palette lists files this client opened, newest first.
  useEffect(() => {
    if (filePath && isDraft === false) recordRecentFile(workspaceId, filePath)
  }, [workspaceId, filePath, isDraft])
  const textual = !!filePath && !shown.documentType
  const bufferPath = textual && !shown.loading && !shown.error ? filePath : null
  const { text, error: attachError } = useBufferText(workspaceId, bufferPath)
  // Source or preview is this client's pick; a conflict's diff is shared.
  const [choice, setChoice] = usePanelView<EditorModeChoice | null>(workspaceId, panelId, 'mode', null)
  const mode: EditorMode | 'merge' = snapshot?.merging && snapshot.conflict === 'changed'
    ? 'merge'
    : editorModeOf(shown, choice)
  const pickMode = useCallback((next: EditorMode) => {
    if (filePath) setChoice({ filePath, mode: next })
  }, [filePath, setChoice])
  const previewable = canPreview(shown)
  const markdown = useTextContent(mode === 'preview' && textual ? text : null)

  useEffect(() => subscribeTheme((theme) => setBackground(theme.editor.colors?.['editor.background'] ?? 'var(--surface-1)')), [])

  const run = useCallback(async (work: () => Promise<unknown>, failure: string) => {
    try {
      await work()
    } catch (err) {
      // A conflict shows in the banner; the snapshot already says so.
      if (!isRpcError(err, 'conflict')) clientUi().showError(errorMessage(err, failure))
    }
  }, [])

  // ---- reveals -------------------------------------------------------------

  const applyReveal = useCallback((reveal: Reveal) => {
    const editor = editorRef.current
    if (editor) revealLine(editor, reveal.line, reveal.column)
    else pendingReveal.current = reveal
  }, [])
  /** The editor shows the file's text. */
  const [bound, setBound] = useState(false)
  const onEditor = useCallback((editor: monaco.editor.IStandaloneCodeEditor | null) => {
    editorRef.current = editor
    setBound(!!editor)
    if (editor && pendingReveal.current) {
      revealLine(editor, pendingReveal.current.line, pendingReveal.current.column)
      pendingReveal.current = null
    }
  }, [])
  const runtimeReveal = snapshot?.reveal ?? null
  useEffect(() => {
    if (!runtimeReveal || appliedReveal === runtimeReveal.seq) return
    setAppliedReveal(runtimeReveal.seq)
    if (previewable) pickMode('code')
    applyReveal(runtimeReveal)
  }, [runtimeReveal, appliedReveal, setAppliedReveal, applyReveal, previewable, pickMode])
  const hasRevealIntent = useClientState(workspaceId, (state) => state.intents.some((intent) => intent.panelId === panelId && intent.kind === 'reveal'))
  useEffect(() => {
    if (!hasRevealIntent) return
    const store = clientStateFor(workspaceId)
    if (!store) return
    let last: Reveal | null = null
    for (const intent of store.takeIntents(panelId)) {
      if (intent.kind === 'reveal') last = intent.data as Reveal
      else store.pushIntent({ panelId: intent.panelId, kind: intent.kind, data: intent.data })
    }
    if (last) {
      if (previewable) pickMode('code')
      applyReveal(last)
    }
  }, [hasRevealIntent, workspaceId, panelId, applyReveal, previewable, pickMode])

  useEffect(() => {
    if (focused && mode === 'code' && panelMayTakeFocus()) editorRef.current?.focus()
  }, [focused, mode])

  // ---- actions -------------------------------------------------------------

  const title = record.title
  const doSave = useCallback(() => {
    if (!snapshot?.filePath) return
    void run(() => save(send, workspaceId, snapshot, title), 'Could not save the file.')
  }, [workspaceId, snapshot, title, run, send])

  const treeOnly = record.fields.treeOnly === true
  const setTreeOnly = useCallback((on: boolean) => {
    documentStoreFor(workspaceId)?.propose({ kind: 'updatePanel', id: panelId, patch: { fields: { treeOnly: on ? true : null } } })
  }, [workspaceId, panelId])

  const openFiles = useCallback(async (paths: string[], openMode?: 'dock' | 'canvas', reveal?: Reveal) => {
    if (openMode === 'canvas') {
      fileViews.openFiles(workspaceId, paths, 'canvas')
      return
    }
    // A tree-only panel shows its editor.
    const [next, ...rest] = paths
    // The others go where this panel's placement flow puts them; a cancel
    // stops the rest.
    for (const path of rest) {
      if (!await fileViews.openFileFrom(workspaceId, path, panelId)) break
    }
    if (!next || !snapshot) return
    let discard = false
    if (next !== filePath) {
      const answer = await confirmUnsaved(send, workspaceId, snapshot, title)
      if (!answer) return
      discard = answer === 'discard'
    }
    if (treeOnly) setTreeOnly(false)
    await run(() => send({
      kind: 'openFile',
      path: next,
      ...(reveal ? { line: reveal.line, ...(reveal.column ? { column: reveal.column } : {}) } : {}),
      ...(discard ? { discard: true } : {}),
    }), 'Could not switch files.')
  }, [fileViews, workspaceId, panelId, snapshot, filePath, send, title, run, treeOnly, setTreeOnly])

  const onConflict = (action: ConflictAction) => {
    const resolve = (resolution: 'reload' | 'keep' | 'merge') => send({ kind: 'resolveConflict', resolution })
    void run(async () => {
      switch (action) {
        case 'reload': return resolve('reload')
        case 'keepMine': return resolve('keep')
        case 'keepBoth': return resolve('merge')
        case 'viewDiff': return send({ kind: 'showMerge', show: true })
        case 'closeDiff': return send({ kind: 'showMerge', show: false })
        case 'dismiss': return resolve('keep')
        case 'saveToRestore':
          await resolve('keep')
          if (snapshot?.filePath) await save(send, workspaceId, snapshot, title)
      }
    }, 'Could not resolve the conflict.')
  }

  const ui = clientUi()
  const openOnGitHub = () => {
    if (!filePath) return
    void run(async () => {
      const page = await workspaceFor(workspaceId).vcs.fileWebUrl({ path: filePath })
      if (page) ui.openExternal(page.url)
      else ui.showError('This file is not in a git repository with a GitHub origin.')
    }, 'Could not open this file on GitHub.')
  }
  const copyPath = (path: string | null) => {
    if (path && ui.writeClipboard) void run(() => ui.writeClipboard!(path), 'Could not copy the path.')
  }

  // The shortcuts the definition claims, from keys or a native menu pick.
  const runClaimed = (action: string | null): boolean => {
    if (action === 'saveFile') {
      doSave()
      return true
    }
    if (action === 'toggleFileExplorer' || action === 'toggleSearch') {
      const view = action === 'toggleSearch' ? 'search' : 'explorer'
      setSidebar({ visible: !(sidebar.visible && sidebar.view === view), view })
      if (view === 'search') setFocusSearch((n) => n + 1)
      return true
    }
    return false
  }
  const runClaimedRef = useRef(runClaimed)
  runClaimedRef.current = runClaimed
  useEffect(() => onPanelShortcut((ws, id, action) => ws === workspaceId && id === panelId && runClaimedRef.current(action)), [workspaceId, panelId])

  // The window's keyboard hands claimed keys to the focused panel; this
  // catches them while the editor has DOM focus without being the focused leaf.
  const onKeyDownCapture = (event: React.KeyboardEvent) => {
    if (!runClaimed(shortcutRegistry().match(event, isMacKeyboard()))) return
    event.preventDefault()
    event.stopPropagation()
  }

  // A collapsed editor leaves the layout, so Monaco stops measuring and drawing.
  const editorVisible = !treeOnly || !(sidebar.visible && !!shown.checkout)

  // ---- render --------------------------------------------------------------

  const { documentType, conflict, loading, dirty, connectedDraft, checkout, draft } = shown
  const error = shown.error ?? attachError
  const root = checkout ?? ''
  const sidebarVisible = sidebar.visible && !!root
  // Sidebar only: the file's own path and actions are hidden.
  const shownFile = editorVisible ? filePath : null
  const notFound = !!error && /ENOENT|no such file|no longer exists/i.test(error)

  return (
    <div className="w-full h-full flex flex-col" onKeyDownCapture={onKeyDownCapture} data-dirty={dirty || undefined}>
      {conflict && <ConflictBanner kind={conflict} showDiff={mode === 'merge'} onAction={onConflict} />}
      <div className="relative h-[var(--bar-h)] shrink-0 border-b border-subtle" style={{ backgroundColor: 'var(--node-chrome-bg, var(--surface-1))' }}>
        <div className="no-scrollbar h-full overflow-x-auto px-[var(--bar-pad)] flex items-center gap-1 text-xs">
          <Tooltip label={shownFile ?? root} action={shownFile && ui.writeClipboard ? 'copyFilePath' : undefined}>
          <button
            onClick={() => copyPath(editorVisible ? filePath : root)}
            disabled={!(editorVisible ? filePath : root) || !ui.writeClipboard}
            className="min-w-0 flex-1 flex items-center gap-1 h-[var(--ctl-h)] px-2 flex items-center rounded-[var(--node-tab-radius,6px)] text-secondary hover:bg-hover hover:text-primary disabled:opacity-40"
            aria-label="Copy path"
          >
            <span className={`${shownFile ? 'max-w-[40%]' : ''} truncate text-muted`}>{pathDisplayName(root) || 'Files'}</span>
            {shownFile && <><ChevronRight size={12} className="shrink-0 text-muted" /><span className="truncate text-primary">{draft ? title : relativeDisplayPath(shownFile, root)}</span></>}
            {ui.writeClipboard && <Copy size={12} className="shrink-0" />}
          </button>
          </Tooltip>
          {editorVisible && draft && <button className="shrink-0 rounded px-2 py-1 text-primary hover:bg-hover" disabled={!snapshot} onClick={() => snapshot && void run(() => saveAs(send, workspaceId, snapshot, title), 'Could not save the file.')}>Save As…</button>}
          {editorVisible && connectedDraft?.syncError && <Tooltip label={connectedDraft.syncError}><button className="shrink-0 text-error" onClick={doSave}>Save failed · Retry</button></Tooltip>}
          {editorVisible && previewable && !draft && (
            <Tooltip label={mode === 'preview' ? 'Show source' : 'Preview markdown'}>
            <button
              onClick={() => pickMode(mode === 'preview' ? 'code' : 'preview')}
              className={`shrink-0 h-[var(--ctl-h)] px-2 flex items-center rounded-[var(--node-tab-radius,6px)] text-xs font-medium transition-colors ${mode === 'preview' ? 'bg-agent/15 text-agent hover:bg-agent/25' : 'bg-surface-3 text-secondary hover:bg-surface-4 hover:text-primary'}`}
            >{mode === 'preview' ? 'Source' : 'Preview'}</button>
            </Tooltip>
          )}
          {editorVisible && filePath && !draft && isHtmlFile(filePath) && panelTypeOpening('url') && (
            <button
              onClick={() => void run(() => openFileInBrowser(workspaceId, filePath, panelId), 'Could not open the file in a browser.')}
              className="shrink-0 h-[var(--ctl-h)] px-2 flex items-center rounded-[var(--node-tab-radius,6px)] text-xs font-medium transition-colors bg-surface-3 text-secondary hover:bg-surface-4 hover:text-primary"
            >Open in browser</button>
          )}
          {editorVisible && <IconButton label="Open on GitHub" bar onClick={openOnGitHub} disabled={!filePath || draft}><Github size={14} /></IconButton>}
          <IconButton
            label={editorVisible ? 'Show sidebar only' : 'Show editor'}
            tooltip={editorVisible ? 'Show only the file tree' : 'Show the editor next to the tree'}
            bar
            onClick={() => {
              if (editorVisible) setSidebar({ ...sidebar, visible: true })
              setTreeOnly(editorVisible)
            }}
            disabled={!root}
            aria-pressed={!editorVisible}
          >
            {editorVisible ? <PanelLeftClose size={15} /> : <PanelLeftOpen size={15} />}
          </IconButton>
          <IconButton
            label="Files sidebar"
            action="toggleFileExplorer"
            tooltip={sidebarVisible && sidebar.view === 'explorer' ? 'Hide files' : 'Show files'}
            bar
            active={sidebarVisible && sidebar.view === 'explorer'}
            onClick={() => setSidebar({ visible: !(sidebarVisible && sidebar.view === 'explorer'), view: 'explorer' })}
            disabled={!root}
            aria-pressed={sidebarVisible && sidebar.view === 'explorer'}
          >
            <Folders size={15} />
          </IconButton>
          <IconButton
            label="Search sidebar"
            action="toggleSearch"
            tooltip={sidebarVisible && sidebar.view === 'search' ? 'Hide search' : 'Search in files'}
            bar
            active={sidebarVisible && sidebar.view === 'search'}
            onClick={() => {
              setSidebar({ visible: !(sidebarVisible && sidebar.view === 'search'), view: 'search' })
              setFocusSearch((n) => n + 1)
            }}
            disabled={!root}
            aria-pressed={sidebarVisible && sidebar.view === 'search'}
          >
            <Search size={15} />
          </IconButton>
        </div>
      </div>
      <div className="flex-1 min-h-0 flex" style={{ backgroundColor: background, '--file-explorer-bg': background } as CSSProperties}>
        <div
          aria-hidden={!editorVisible}
          className={`${editorVisible ? 'flex-1' : 'hidden'} min-w-0 relative overflow-hidden`}
        >
          {documentType && filePath && (
            <Suspense fallback={<ContentLoading label="Loading file" className="h-full" />}>
              <FilePreview workspaceId={workspaceId} filePath={filePath} />
            </Suspense>
          )}
          {textual && mode === 'merge' && conflict === 'changed' && filePath && (
            <MergeView workspaceId={workspaceId} filePath={filePath} text={text} font={font} />
          )}
          {textual && mode === 'preview' && filePath && <MarkdownPreview content={markdown} workspaceId={workspaceId} panelId={panelId} filePath={filePath} />}
          {textual && error && (
            <PanelCenteredState
              className="absolute inset-0 z-20 bg-surface-1 px-6"
              title={notFound ? 'File not found in this worktree' : 'Couldn’t open this file'}
              description={<span className="break-all text-secondary">{notFound
                ? `${filePath ? relativeDisplayPath(filePath, root) : 'This file'} is not present here. Open a file from Files.`
                : error}</span>}
            />
          )}
          {!documentType && !error && (loading || (textual && (!text || (mode === 'code' && !bound)))) && (
            <div className="absolute inset-0 z-20" style={{ backgroundColor: background }}><ContentLoading label="Loading file" className="h-full" /></div>
          )}
          {textual && filePath && (
            <Suspense>
              <CodeEditor panelId={panelId} filePath={filePath} text={text} font={font} hidden={mode !== 'code' || !!error} onEditor={onEditor} />
            </Suspense>
          )}
        </div>
        {root && (
          <NavigationSidebar
            workspaceId={workspaceId}
            panelId={panelId}
            root={root}
            view={sidebar.view}
            visible={sidebarVisible}
            fill={!editorVisible}
            focusToken={focusSearch}
            focusInput={sidebarVisible && visible && focused}
            onHide={() => setSidebar({ ...sidebar, visible: false })}
            onOpenFiles={(paths, openMode, reveal) => { void openFiles(paths, openMode, reveal) }}
          />
        )}
      </div>
    </div>
  )
}
