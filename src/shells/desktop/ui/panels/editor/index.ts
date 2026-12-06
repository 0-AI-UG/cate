// The editor's client entry: registers the view, the close guard that asks
// about unsaved edits and the path copy actions; the shell installs the
// font settings source and starts the Files tree on workspace open.

import { registerPanelCloseGuard } from '@client/host'
import { registerPanelView } from '../../client/host/views'
import { editorCloseGuard } from './closeGuard'
import { registerEditorPathActions } from './pathActions'

registerPanelView('editor', () => import('./EditorView'))
registerPanelCloseGuard('editor', editorCloseGuard)
registerEditorPathActions()

export { installEditorSettings, type EditorSettingsSource } from './editorSettings'
export { closeEditor, confirmUnsaved } from './editorActions'
export { editorCloseGuard } from './closeGuard'
