// CLI settings page (kernel/api's slice): the `cate` API master switch, the
// control switch, the opt-ins the API declares (rendered from `CATE_API` so
// the page and the runtime's gate cannot drift) and telling agents about it. Workspace settings: they apply for everyone in the workspace.

import { SettingRow, Toggle } from '../interaction'
import { setWorkspaceSetting, useWorkspaceSettings } from '../settings'
import { cliOptInsOf } from '@kernel/api/contract'
import type { WorkspaceSettingKey } from '@panels/settings'
import { CATE_API } from '@panels/api'

export function CliSettingsPage({ workspaceId }: { workspaceId: string | null }): JSX.Element | null {
  const settings = useWorkspaceSettings(workspaceId)
  if (!workspaceId) return null
  const off = !settings.cliEnabled
  const set = (key: Parameters<typeof setWorkspaceSetting>[1], value: boolean) => {
    void setWorkspaceSetting(workspaceId, key, value as never).catch(() => {})
  }

  const optIns = cliOptInsOf(CATE_API)

  return (
    <div className="flex flex-col gap-1">
      <SettingRow
        label="Command-line control (cate CLI)"
        description="Lets agents and tools running in this workspace's terminals drive Cate through the `cate` command. New terminals pick up a change."
      >
        <Toggle checked={settings.cliEnabled} onChange={(v) => set('cliEnabled', v)} />
      </SettingRow>
      <SettingRow
        label="Allow control"
        keywords="cli permissions browser terminal panels editor agents control click type keystrokes create close"
        description="Lets the CLI act, not only read: create and close panels, type into terminals, open files, drive browsers and start and prompt agents."
      >
        <Toggle checked={settings.cliControlEnabled} onChange={(v) => set('cliControlEnabled', v)} disabled={off} />
      </SettingRow>
      {optIns.map((optIn) => (
        <SettingRow key={optIn.key} label={optIn.label} description={optIn.detail}>
          <Toggle
            checked={(settings as Record<string, unknown>)[optIn.key] === true}
            onChange={(v) => set(optIn.key as WorkspaceSettingKey, v)}
            disabled={off || !settings.cliControlEnabled}
          />
        </SettingRow>
      ))}
      <SettingRow
        label="Tell agents about the cate CLI"
        keywords="cate-cli skill context prompt"
        description="Every agent in this workspace gets the cate-cli skill with its first prompt, so it knows the `cate` command."
      >
        <Toggle checked={settings.cliSkillEnabled} onChange={(v) => set('cliSkillEnabled', v)} disabled={off} />
      </SettingRow>
    </div>
  )
}
