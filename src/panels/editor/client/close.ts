// Closing an editor asks about its unsaved edits first.
// The session decides whether they would be lost: another editor showing
// the same buffer keeps them. A shell that can save adds `save`.

import type { PanelWork } from '@client/host'
import { clientUi } from '@kernel/interaction'
import type { EditorSnapshot } from '../contract'

export const editorWork: PanelWork<EditorSnapshot> = {
  noun: { one: 'editor with unsaved edits', many: 'editors with unsaved edits' },
  ask({ record, session }) {
    const shown = (session.getSnapshot() as { snapshot: EditorSnapshot } | null)?.snapshot.filePath
    const recorded = typeof record.fields.filePath === 'string' ? record.fields.filePath : undefined
    return clientUi().confirmUnsavedChanges({ fileName: record.title, filePath: shown ?? recorded })
  },
}
