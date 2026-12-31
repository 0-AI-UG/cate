// The pages of a computer's workspaces, composed from the slices below ui/app
// and the rows of slices without a component of their own (services/terminal,
// services/browser). Sharing is only opened from here: its dialog holds who
// can connect and the devices.

import { workspaceIdOn } from '@client/machines'
import type { MachineSettingKey, MachineSettings } from '@panels/settings'
import { SecondaryButton, Select, SettingRow, TextInput } from '../../../kernel/interaction'
import { setMachineSetting, useMachineSetting, useMachineSettings } from '../../../kernel/settings'
import { AgentAccessSettings } from '../../../kernel/api'
import { NETWORK_ACCESS } from '../../../runtime/daemon'
import { AgentSetupSettings } from '../../../services/agents'
import { GitHubSettings } from '../../../workspace/repository'
import { selectWorkspace } from '../../navigation'
import { useUIStore } from '../../state/uiStore'
import { openAgentSetupTerminal } from '../agentSetupNavigation'
import type { SettingsPageProps } from '../registry'

function set<K extends MachineSettingKey>(machine: string, key: K, value: MachineSettings[K]): void {
  void setMachineSetting(machine, key, value).catch(() => { /* the mirror reverts */ })
}

export function AgentsPage({ machine, workspaceId }: SettingsPageProps): JSX.Element {
  return <>
    <AgentSetupSettings machine={machine} workspaceId={workspaceId}
      onOpenSetupTerminal={(operation) => openAgentSetupTerminal(workspaceIdOn(machine, operation.workspaceId), operation.panelId)} />
    <div className="-mx-3 border-t border-subtle px-3 pt-1"><AgentAccessSettings machine={machine} /></div>
  </>
}

/** The overlay shows the selected workspace, which may be another one. */
function showPullRequests(workspaceId: string): void {
  if (useUIStore.getState().selectedWorkspaceId !== workspaceId) void selectWorkspace(workspaceId)
  useUIStore.getState().openOverlay({ view: 'pullRequests' })
}

export function SourceControlPage({ machine, workspaceId }: SettingsPageProps): JSX.Element {
  return <GitHubSettings machine={machine} onShowPullRequests={workspaceId ? () => showPullRequests(workspaceId) : undefined} />
}

export function ToolsPage({ machine }: SettingsPageProps): JSX.Element {
  const settings = useMachineSettings(machine)
  return (
    <div className="flex flex-col gap-1">
      <SettingRow label="Terminal shell" description="Path of the shell new terminals start. Blank uses the computer's default." keywords="default shell path zsh bash fish">
        <TextInput value={settings.defaultShellPath} onChange={(v) => set(machine, 'defaultShellPath', v)} placeholder="Automatic" />
      </SettingRow>
      <SettingRow label="Search engine" description="Used when you type a search into a browser's address bar." keywords="web Google DuckDuckGo Bing Brave">
        <Select
          value={settings.browserSearchEngine}
          onChange={(v) => set(machine, 'browserSearchEngine', v as MachineSettings['browserSearchEngine'])}
          options={[
            { value: 'google', label: 'Google' },
            { value: 'duckDuckGo', label: 'DuckDuckGo' },
            { value: 'bing', label: 'Bing' },
            { value: 'brave', label: 'Brave' },
          ]}
        />
      </SettingRow>
    </div>
  )
}

export function SharingPage({ machine }: SettingsPageProps): JSX.Element {
  const network = useMachineSetting(machine, 'runtimeNetwork')
  return (
    <SettingRow
      label={`Who can connect: ${NETWORK_ACCESS.find((option) => option.value === network)!.label}`}
      description="Choose who can connect, pair a device and see your devices."
      keywords="share remote phone pair pairing qr code devices network access nearby anywhere off cate connect"
    >
      <SecondaryButton onClick={() => useUIStore.getState().openShareComputer(machine)}>Share…</SecondaryButton>
    </SettingRow>
  )
}
