// Saving an editor's edits as it closes, on the desktop: a draft asks where.

import type { PanelWork } from '@client/host'
import { editorWork } from '@panels/editor/client'
import type { EditorSnapshot } from '@panels/editor/contract'
import { save } from './editorActions'

export const desktopEditorWork: PanelWork<EditorSnapshot> = {
  ...editorWork,
  save({ workspaceId, record, session }) {
    // The session's snapshot says whether the file is a draft; before it
    // arrives, the record's path is saved in place.
    const snapshot = (session.getSnapshot() as { snapshot: EditorSnapshot } | null)?.snapshot
    const filePath = typeof record.fields.filePath === 'string' ? record.fields.filePath : ''
    return save((op) => session.send(op), workspaceId, snapshot ?? { filePath, draft: false, checkout: null }, record.title)
  },
}
