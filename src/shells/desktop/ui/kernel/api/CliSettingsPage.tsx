// CLI settings page (kernel/api's slice): the `cate` API master switch, the
// control switch, the opt-ins the API declares (rendered from `CATE_API` so
// the page and the runtime's gate cannot drift) and the bundled cate-cli
// skill. Workspace settings: they apply for everyone in the workspace.

import { useState } from 'react'
import { useRuntime } from '../rpc'
import { SecondaryButton, SettingRow, Toggle, Tooltip } from '../interaction'
import { errorMessage } from '@kernel/interaction'
import { setWorkspaceSetting, useWorkspaceSettings } from '../settings'
import { cliOptInsOf } from '@kernel/api/contract'
import type { WorkspaceSettingKey } from '@panels/settings'
import { CATE_API } from '@panels/api'

export function CliSettingsPage({ workspaceId }: { workspaceId: string | null }): JSX.Element | null {
  const settings = useWorkspaceSettings(workspaceId)
  const runtime = useRuntime(workspaceId)
  const [reinstalling, setReinstalling] = useState(false)
  const [status, setStatus] = useState<{ ok: boolean; message: string } | null>(null)
  if (!workspaceId) return null
  const off = !settings.cliEnabled
  const set = (key: Parameters<typeof setWorkspaceSetting>[1], value: boolean) => {
    void setWorkspaceSetting(workspaceId, key, value as never).catch(() => {})
  }

  const reinstallSkill = async () => {
    if (!runtime || reinstalling) return
    setReinstalling(true)
    setStatus(null)
    try {
      const result = await runtime.skills.reinstallBundled({ name: 'cate-cli' })
      setStatus({ ok: true, message: `Reinstalled for ${result.installedTargets} agent target${result.installedTargets === 1 ? '' : 's'}.` })
    } catch (err) {
      setStatus({ ok: false, message: errorMessage(err, 'Could not reinstall the skill.') })
    } finally {
      setReinstalling(false)
    }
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
        label="Install cate CLI skill"
        description="Install the cate-cli skill into this workspace so agents learn the `cate` command. Installs once, never overwrites edits; uninstalls stick."
        hint={status && <span className={`text-xs ${status.ok ? 'text-success' : 'text-danger'}`}>{status.message}</span>}
      >
        <div className="flex items-center gap-2">
          <Tooltip label="Replace installed copies with the bundled skill">
            <SecondaryButton onClick={() => void reinstallSkill()} disabled={!runtime} loading={reinstalling}>
              {reinstalling ? 'Reinstalling' : 'Reinstall skill'}
            </SecondaryButton>
          </Tooltip>
          <Toggle checked={settings.cliSkillInstallEnabled} onChange={(v) => set('cliSkillInstallEnabled', v)} />
        </div>
      </SettingRow>
    </div>
  )
}
