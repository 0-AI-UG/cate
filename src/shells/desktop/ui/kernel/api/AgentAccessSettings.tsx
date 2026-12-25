// What the agents in Cate's terminals may do with Cate (kernel/api's slice):
// the `cate` command, and the opt-ins its API declares (rendered from
// `CATE_API` so the rows and the runtime's gate cannot drift).

import { SettingRow, Toggle } from '../interaction'
import { setMachineSetting, useMachineSettings } from '../settings'
import { CLI_LABEL, cliOptInsOf } from '@kernel/api/contract'
import type { MachineSettingKey } from '@panels/settings'
import { CATE_API } from '@panels/api'

export function AgentAccessSettings({ machine }: { machine: string }): JSX.Element {
  const settings = useMachineSettings(machine)
  const set = (key: Parameters<typeof setMachineSetting>[1], value: boolean) => {
    void setMachineSetting(machine, key, value as never).catch(() => {})
  }
  return (
    <div className="flex flex-col gap-1">
      <SettingRow
        label={CLI_LABEL}
        keywords="cli command line cate skill permissions browser terminal panels"
        description="Agents know the `cate` command and can use it to open panels, type in terminals, drive browsers and start other agents."
      >
        <Toggle checked={settings.cliEnabled} onChange={(v) => set('cliEnabled', v)} />
      </SettingRow>
      {cliOptInsOf(CATE_API).map((optIn) => (
        <SettingRow key={optIn.key} label={optIn.label} description={optIn.detail} keywords="cli permissions browser login">
          <Toggle
            checked={(settings as Record<string, unknown>)[optIn.key] === true}
            onChange={(v) => set(optIn.key as MachineSettingKey, v)}
            disabled={!settings.cliEnabled}
          />
        </SettingRow>
      ))}
    </div>
  )
}
