// The person's own pages besides Appearance: the rows of slices without a page
// of their own (workspace/notifications, services/terminal, services/browser,
// ui/client/layout and the desktop shell).

import { useEffect, useState } from 'react'
import { clientUi } from '@kernel/interaction'
import { storedShortcut } from '@kernel/interaction/contract'
import { Button, Select, SettingRow, TextInput, Toggle, keyLabel } from '../../../kernel/interaction'
import type { ClientSettings } from '../../../../settings'
import { setClientSetting, useClientSetting } from '../../../kernel/settings'
import { ShortcutsSetting } from './ShortcutsSetting'

/** The native Quit item's key (an Electron role, not an action). */
const QUIT_KEY = storedShortcut('q', { command: true })

export function GeneralPage(): JSX.Element {
  const warnBeforeQuit = useClientSetting('warnBeforeQuit')
  const notify = useClientSetting('notificationsEnabled')
  const unfocusedOnly = useClientSetting('notifyOnlyWhenUnfocused')
  const beta = useClientSetting('betaUpdatesEnabled')
  return (
    <div className="flex flex-col gap-1">
      <SettingRow label="Notifications" description="When an agent finishes or needs input.">
        <Select
          value={!notify ? 'off' : unfocusedOnly ? 'background' : 'always'}
          onChange={(choice) => {
            setClientSetting('notificationsEnabled', choice !== 'off')
            if (choice !== 'off') setClientSetting('notifyOnlyWhenUnfocused', choice === 'background')
          }}
          options={[
            { value: 'off', label: 'Off' },
            { value: 'background', label: 'When Cate is in the background' },
            { value: 'always', label: 'Always' },
          ]}
        />
      </SettingRow>
      <SettingRow label="Warn before quit" description={`Ask before quitting with ${keyLabel(QUIT_KEY)}`}>
        <Toggle checked={warnBeforeQuit} onChange={(v) => setClientSetting('warnBeforeQuit', v)} />
      </SettingRow>
      <SettingRow
        label="Receive beta builds"
        keywords="updates pre-release"
        description="Get early access to less stable pre-release builds. Turning this off keeps any beta you've installed until stable catches up."
      >
        <Toggle checked={beta} onChange={(v) => setClientSetting('betaUpdatesEnabled', v)} />
      </SettingRow>
      <SettingRow
        label="Privacy"
        description="Cate collects anonymous usage data and crash reports to improve the app. No file paths, workspace names, or personal data."
      >
        <Button variant="link" className="text-[12px] font-medium whitespace-nowrap" onClick={() => clientUi().openExternal('https://cate.cero-ai.com/privacy')}>Privacy Policy</Button>
      </SettingRow>
    </div>
  )
}

export function InputPage(): JSX.Element {
  const linkTarget = useClientSetting('linkOpenTarget')
  const snapToGrid = useClientSetting('snapToGrid')
  const optionIsMeta = useClientSetting('terminalOptionIsMeta')
  return (
    <div className="flex flex-col gap-1">
      <SettingRow
        label="Open links"
        keywords="Ask each time In Cate In system browser terminal markdown"
        description="Where a web link in a terminal or a markdown preview opens. Cmd/Ctrl+Shift+click in a terminal always uses the system browser."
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
      <SettingRow label="Snap to grid" description="Align panels to the grid while dragging and resizing. Hold Alt to bypass." keywords="canvas">
        <Toggle checked={snapToGrid} onChange={(v) => setClientSetting('snapToGrid', v)} />
      </SettingRow>
      <SettingRow label="Use ⌥ Option as Meta" description="In terminals. On: ⌥+key sends Meta/ESC (e.g. ⌥F / ⌥B word motion). Off: ⌥ types special characters.">
        <Toggle checked={optionIsMeta} onChange={(v) => setClientSetting('terminalOptionIsMeta', v)} />
      </SettingRow>
      <ShortcutsSetting />
    </div>
  )
}

export function AdvancedPage(): JSX.Element {
  const proxyUrl = useClientSetting('browserProxyUrl')
  const gpu = useClientSetting('disableGpuRasterization')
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
        label="Browser proxy"
        description="Workspaces on this computer use its system proxy when empty. Supports authenticated HTTP/HTTPS proxies, SOCKS proxies, PAC URLs (.pac or pac+https://…), and ;bypass= lists. Workspaces on other computers support HTTP proxy URLs only."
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
      <SettingRow label="Disable GPU rasterization" description="Works around garbled text on some GPUs. Applies after a restart.">
        <Toggle checked={gpu} onChange={(v) => setClientSetting('disableGpuRasterization', v)} />
      </SettingRow>
    </div>
  )
}
