import { act } from 'react'
import { createRoot } from 'react-dom/client'
import { expect, it, vi } from 'vitest'
import changelog from '../../../../../../CHANGELOG.md?raw'
import { installClientApp, type ClientApp } from '../app'
import { parseChangelog } from '../dialogs/changelog'
import { TELEMETRY_NOTICE_VERSION, createUiStateStore, installUiState } from '../../kernel/state'
import { WhatsNewOverlay, useWhatsNewPending } from './WhatsNew'

it('an update signals its notes until they were shown once', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  const version = parseChangelog(changelog)[0]!.version
  const saved = { telemetryNoticeAcknowledgedVersion: TELEMETRY_NOTICE_VERSION, onboardingCompleted: true, whatsNewSeenVersion: '0.0.1' }
  const ui = createUiStateStore({ get: async () => saved, set: async () => {}, subscribe: () => () => {} } as never)
  await ui.load()
  installUiState(ui)
  installClientApp({ version } as ClientApp)
  let pending: boolean | undefined
  const Signal = () => { pending = useWhatsNewPending().pending; return null }
  const host = document.createElement('div')
  document.body.appendChild(host)
  const root = createRoot(host)
  try {
    await act(async () => root.render(<Signal />))
    expect(pending).toBe(true)
    await act(async () => root.render(<><Signal /><WhatsNewOverlay workspaceId={null} section="0.0.1" onClose={() => {}} /></>))
    expect(document.querySelector(`[data-release="${version}"]`)?.textContent).toContain('This version')
    expect(ui.getSnapshot().whatsNewSeenVersion).toBe(version)
    expect(pending).toBe(false)
  } finally {
    await act(async () => root.unmount())
    host.remove()
    installClientApp(null)
    installUiState(null)
    vi.unstubAllGlobals()
  }
})
