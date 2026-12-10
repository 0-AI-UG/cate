// Small pages: ui/app's own slice (Notifications) and the pages
// of slices whose owners have no page of their own yet (Editor from
// panels/editor, Terminal from services/terminal, Browser from
// services/browser). Terminal and Browser have a device page and a
// workspace page each, so no page mixes the two.

import { useEffect, useState } from 'react'
import { NumberInput, SecondaryButton, Select, SettingRow, TextInput, Toggle } from '../../../kernel/interaction'
import { errorMessage } from '@kernel/interaction'
import type { WorkspaceSettingKey, WorkspaceSettings } from '@panels/settings'
import type { ClientSettings } from '../../../../settings'
import {
  setClientSetting,
  setWorkspaceSetting,
  useClientSetting,
  useWorkspaceSettings,
} from '../../../kernel/settings'
import { tryRuntimeFor } from '@kernel/rpc/client'
import type { SettingsPageProps } from '../registry'

function setWs<K extends WorkspaceSettingKey>(workspaceId: string, key: K, value: WorkspaceSettings[K]): void {
  void setWorkspaceSetting(workspaceId, key, value).catch(() => { /* the mirror reverts */ })
}

export function NotificationsPage(): JSX.Element {
  const enabled = useClientSetting('notificationsEnabled')
  const unfocusedOnly = useClientSetting('notifyOnlyWhenUnfocused')
  return (
    <div className="flex flex-col gap-1">
      <SettingRow label="Enable notifications" description="Show a notification when an agent finishes or needs input">
        <Toggle checked={enabled} onChange={(v) => setClientSetting('notificationsEnabled', v)} />
      </SettingRow>
      <SettingRow label="Only when window unfocused" description="Skip notifications while Cate is in focus">
        <Toggle checked={unfocusedOnly} onChange={(v) => setClientSetting('notifyOnlyWhenUnfocused', v)} disabled={!enabled} />
      </SettingRow>
    </div>
  )
}

export function EditorPage(): JSX.Element {
  const fontSize = useClientSetting('editorFontSize')
  const fontFamily = useClientSetting('editorFontFamily')
  return (
    <div className="flex flex-col gap-1">
      <SettingRow label="Editor font size">
        <NumberInput value={fontSize} onChange={(v) => setClientSetting('editorFontSize', v)} min={8} max={32} step={1} />
      </SettingRow>
      <SettingRow label="Editor font family" description="Blank = default (Menlo, Monaco)">
        <TextInput value={fontFamily} onChange={(v) => setClientSetting('editorFontFamily', v)} placeholder="e.g., JetBrains Mono" />
      </SettingRow>
    </div>
  )
}

export function TerminalPage(): JSX.Element {
  const fontFamily = useClientSetting('terminalFontFamily')
  const fontSize = useClientSetting('terminalFontSize')
  const cursorBlink = useClientSetting('terminalCursorBlink')
  const optionIsMeta = useClientSetting('terminalOptionIsMeta')
  return (
    <div className="flex flex-col gap-1">
      <SettingRow label="Font family override">
        <TextInput value={fontFamily} onChange={(v) => setClientSetting('terminalFontFamily', v)} placeholder="e.g., Menlo, Monaco" />
      </SettingRow>
      <SettingRow label="Font size override" description="0 = use default">
        <NumberInput value={fontSize} onChange={(v) => setClientSetting('terminalFontSize', v)} min={0} max={32} step={1} />
      </SettingRow>
      <SettingRow label="Blink cursor" description="A steady cursor avoids a compositor redraw on every blink, saving power when idle.">
        <Toggle checked={cursorBlink} onChange={(v) => setClientSetting('terminalCursorBlink', v)} />
      </SettingRow>
      <SettingRow label="Use ⌥ Option as Meta" description="On: ⌥+key sends Meta/ESC (e.g. ⌥F / ⌥B word motion). Off: ⌥ types special characters.">
        <Toggle checked={optionIsMeta} onChange={(v) => setClientSetting('terminalOptionIsMeta', v)} />
      </SettingRow>
    </div>
  )
}

export function WorkspaceTerminalPage({ workspaceId }: SettingsPageProps): JSX.Element | null {
  const ws = useWorkspaceSettings(workspaceId)
  if (!workspaceId) return null
  return (
    <div className="flex flex-col gap-1">
      <SettingRow label="Default shell path" description="Leave blank to auto-detect ($SHELL, then a platform default).">
        <TextInput value={ws.defaultShellPath} onChange={(v) => setWs(workspaceId, 'defaultShellPath', v)} placeholder="Auto-detect" />
      </SettingRow>
      <SettingRow label="Scrollback" description="Lines each terminal keeps.">
        <NumberInput value={ws.terminalScrollback} onChange={(v) => setWs(workspaceId, 'terminalScrollback', v)} min={100} max={10000} step={100} />
      </SettingRow>
    </div>
  )
}

export function BrowserPage(): JSX.Element {
  const proxyUrl = useClientSetting('browserProxyUrl')
  const linkTarget = useClientSetting('linkOpenTarget')
  const [proxyDraft, setProxyDraft] = useState(proxyUrl)

  useEffect(() => { setProxyDraft(proxyUrl) }, [proxyUrl])

  const saveProxy = () => {
    const value = proxyDraft.trim()
    setProxyDraft(value)
    if (value !== proxyUrl) setClientSetting('browserProxyUrl', value)
  }

  return (
    <div className="flex flex-col gap-1">
      <SettingRow
        label="Open links"
        keywords="Ask each time In Cate In system browser terminal markdown"
        description="Where a web link opens when you click it in a terminal (Cmd/Ctrl+click) or a markdown preview. Cmd/Ctrl+Shift+click in a terminal always uses the system browser."
      >
        <Select
          value={linkTarget}
          onChange={(v) => setClientSetting('linkOpenTarget', v as ClientSettings['linkOpenTarget'])}
          options={[
            { value: 'ask', label: 'Ask each time' },
            { value: 'cate', label: 'In Cate' },
            { value: 'external', label: 'In system browser' },
          ]}
        />
      </SettingRow>
      <SettingRow
        label="Proxy"
        description="Local workspaces use your system proxy when empty. Supports authenticated HTTP/HTTPS proxies, SOCKS proxies, PAC URLs (.pac or pac+https://…), and ;bypass= lists. Remote workspaces support HTTP proxy URLs only."
      >
        <TextInput
          value={proxyDraft}
          onChange={setProxyDraft}
          onBlur={saveProxy}
          onKeyDown={(e) => { if (e.key === 'Enter') e.currentTarget.blur() }}
          placeholder="http://proxy.company.com:8080"
          layoutClassName="w-72 px-2"
          className="font-mono"
        />
      </SettingRow>
    </div>
  )
}

export function WorkspaceBrowserPage({ workspaceId }: SettingsPageProps): JSX.Element | null {
  const ws = useWorkspaceSettings(workspaceId)
  const [confirmingClear, setConfirmingClear] = useState(false)
  const [message, setMessage] = useState('')

  const clearHistory = async () => {
    if (!workspaceId) return
    if (!confirmingClear) {
      setConfirmingClear(true)
      setMessage('')
      return
    }
    try {
      await tryRuntimeFor(workspaceId)?.browserData.clearHistory()
      setMessage('History cleared.')
    } catch (err) {
      setMessage(errorMessage(err, 'Could not clear history.'))
    }
    setConfirmingClear(false)
  }

  if (!workspaceId) return null
  return (
    <div className="flex flex-col gap-1">
      <SettingRow label="Search engine" keywords="Google DuckDuckGo Bing Brave">
        <Select
          value={ws.browserSearchEngine}
          onChange={(v) => setWs(workspaceId, 'browserSearchEngine', v as WorkspaceSettings['browserSearchEngine'])}
          options={[
            { value: 'google', label: 'Google' },
            { value: 'duckDuckGo', label: 'DuckDuckGo' },
            { value: 'bing', label: 'Bing' },
            { value: 'brave', label: 'Brave' },
          ]}
        />
      </SettingRow>
      <SettingRow
        label="Clear browsing history"
        description="The history the browser panels share."
        hint={message ? <span className="text-xs text-muted">{message}</span> : undefined}
      >
        <SecondaryButton onClick={() => void clearHistory()}>
          {confirmingClear ? 'Confirm clear' : 'Clear…'}
        </SecondaryButton>
      </SettingRow>
    </div>
  )
}
