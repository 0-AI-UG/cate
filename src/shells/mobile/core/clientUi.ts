// The iOS core's ClientUi: links leave through the app's system browser.
// The app asks questions natively through the bridge; where a tapped link opens
// waits in the state for the app to ask (`MobileLinks`). Desktop-only dialogs
// such as save paths remain with those views.

import type { ClientUi } from '@kernel/interaction/contract'
import type { MobileBridge } from '../contract'
import type { MobileLinks } from './links'

export function createMobileClientUi(bridge: MobileBridge, links: MobileLinks): ClientUi {
  const ui = {
    openExternal: (url: string) => { void bridge('app.openUrl', { url }).catch(() => {}) },
    openSettings: () => {},
    confirm: (message: string) => bridge('app.confirm', { message }),
    showError: (message: string) => { console.warn(message) },
    showContextMenu: async () => null,
    // The phone does not save for the person: it drops the edits or keeps them.
    confirmUnsavedChanges: async ({ fileName }: { fileName?: string }) =>
      await bridge('app.confirm', {
        title: 'Close without saving?',
        message: `${fileName || 'This file'} has unsaved edits. Closing it will lose them.`,
        confirmLabel: 'Close Without Saving',
      })
        ? 'discard' as const
        : 'cancel' as const,
    confirmCloseWork: async ({ message, detail }: { message: string; detail: string }) =>
      await bridge('app.confirm', { title: message, message: `${detail} Closing will lose it.`, confirmLabel: 'Close' })
        ? 'discard' as const
        : 'cancel' as const,
    confirmCloseTerminal: async ({ processName, panelTitle }: { processName: string | null; panelTitle: string }) =>
      await bridge('app.confirm', {
        title: 'Close terminal?',
        message: `${processName || 'A program'} is running in ${panelTitle}. Closing this terminal will stop it.`,
        confirmLabel: 'Close',
      })
        ? 'close' as const
        : 'cancel' as const,
    promptLinkOpen: (url: string) => links.ask(url),
  }
  return ui as unknown as ClientUi
}
