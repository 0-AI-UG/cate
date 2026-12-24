// The desktop ClientUi: in-app message boxes and OS actions over the desktop
// IPC, settings through this window's overlay, and the portable in-app save
// dialog. Methods tied to a feature are installed only when the
// window declares it.

import type { ClientFeature } from '@kernel/rpc/contract'
import type { ClientUi } from '@kernel/interaction/contract'
import { useUIStore } from '../ui/app'
import { showContextMenu, showMessage, type MessageRequest } from '../ui/kernel/interaction'
import { showSavePathDialog } from '../ui/workspace/files'
import type { DesktopApi } from '../contract'

const plural = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`

export function createDesktopClientUi(api: DesktopApi, features: readonly ClientFeature[]): ClientUi {
  const has = (feature: ClientFeature) => features.includes(feature)
  const ask = (request: MessageRequest) => showMessage(request)

  const ui: ClientUi = {
    openExternal: (url) => { void api.os.openExternal(url).catch(() => { /* refused: not a web link */ }) },
    openSettings: (section) => useUIStore.getState().openSettings(section || undefined),
    async confirm(message) {
      return (await ask({ type: 'question', message, buttons: ['OK', 'Cancel'], defaultId: 0, cancelId: 1 })) === 0
    },
    showError(message) {
      void ask({ type: 'error', message, buttons: ['OK'] })
    },
    showContextMenu,
    async confirmUnsavedChanges({ fileName, multiple, filePath }) {
      const lost = "Unsaved changes will be lost."
      const detail = multiple
        ? lost
        : filePath
          ? `${filePath}\n\n${lost}`
          : `Save to choose a location.\n\n${lost}`
      const response = await ask({
        type: 'warning',
        message: `Save changes to ${fileName ?? (multiple ? 'these files' : 'this file')}?`,
        detail,
        buttons: ['Save', "Don't Save", 'Cancel'],
        defaultId: 0,
        cancelId: 2,
      })
      return response === 0 ? 'save' : response === 1 ? 'discard' : 'cancel'
    },
    async confirmCloseTerminal({ processName }) {
      const name = processName?.trim()
      const response = await ask({
        type: 'warning',
        message: name ? `“${name}” is still running. Close this terminal?` : 'This terminal is still running. Close it?',
        detail: 'This stops the running process.',
        buttons: ['Close', 'Cancel'],
        defaultId: 1,
        cancelId: 1,
      })
      return response === 0 ? 'close' : 'cancel'
    },
    async promptLinkOpen(url) {
      const response = await ask({
        type: 'question',
        message: 'Open link',
        detail: url,
        buttons: ['In Cate', 'In System Browser', 'Cancel'],
        defaultId: 0,
        cancelId: 2,
      })
      return response === 0 ? 'cate' : response === 1 ? 'external' : 'cancel'
    },
    async confirmCloseCanvas({ panelCount }) {
      const response = await ask({
        type: 'warning',
        message: 'Close this canvas?',
        detail: `This canvas has ${plural(panelCount, 'open panel', 'open panels')}.`,
        buttons: ['Move to Another Canvas', 'Close All Panels', 'Cancel'],
        defaultId: 0,
        cancelId: 2,
      })
      return response === 0 ? 'move' : response === 1 ? 'close' : 'cancel'
    },
    async confirmCloseWork({ message, detail, canSave }) {
      const answers = canSave ? ['save', 'discard', 'cancel'] as const : ['discard', 'cancel'] as const
      const response = await ask({
        type: 'warning',
        message,
        detail,
        buttons: canSave ? ['Save and Close', 'Close Without Saving', 'Cancel'] : ['Close', 'Cancel'],
        defaultId: canSave ? 0 : 1,
        cancelId: answers.length - 1,
      })
      return answers[response] ?? 'cancel'
    },
    async confirmRemoveArea({ title, panels, items }) {
      const held = [
        ...(panels ? [plural(panels, 'panel', 'panels')] : []),
        ...(items ? [plural(items, 'note, skill or area', 'notes, skills and areas')] : []),
      ].join(' and ')
      const response = await ask({
        type: 'warning',
        message: `Delete the area “${title || 'Untitled'}”?`,
        detail: `It holds ${held}.`,
        buttons: ['Delete Area Only', 'Delete Area and Everything in It', 'Cancel'],
        defaultId: 0,
        cancelId: 2,
      })
      return response === 0 ? 'area' : response === 1 ? 'contents' : 'cancel'
    },
    pickSavePath: showSavePathDialog,
    async confirmImportEntries({ count, destName }) {
      const response = await ask({
        type: 'question',
        message: `Copy ${plural(count, 'item', 'items')} into "${destName}"?`,
        buttons: ['Copy', 'Cancel'],
        defaultId: 0,
        cancelId: 1,
      })
      return response === 0 ? 'copy' : 'cancel'
    },
  }

  if (has('clipboard')) {
    ui.writeClipboard = (text) => api.os.writeClipboard(text)
    ui.readClipboard = () => api.os.readClipboard()
  }
  if (has('osNotifications')) {
    ui.notify = ({ title, body, action }) => { void api.os.notify({ title, body, action }) }
  }
  return ui
}
