// The editor's client entry: registers the view, how it closes with
// unsaved edits and the path copy actions; the shell installs the
// font settings source and starts the Files tree on workspace open.

import { registerPanelClose } from '@client/host'
import { registerPanelView } from '../../client/host/views'
import { desktopEditorWork } from './close'
import { registerEditorPathActions } from './pathActions'

registerPanelView('editor', () => import('./EditorView'))
registerPanelClose('editor', { work: desktopEditorWork })
registerEditorPathActions()

export { installEditorSettings, type EditorSettingsSource } from './editorSettings'
export { confirmUnsaved } from './editorActions'
