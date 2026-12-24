// Canvas pages: this device's (ui/client/layout's canvas slice) and the
// workspace's (`panelRelationsEnabled` from workspace/relations).

import { SettingRow, Select, Toggle } from '../../../kernel/interaction'
import { setClientSetting, setWorkspaceSetting, useClientSetting, useWorkspaceSetting } from '../../../kernel/settings'
import type { ClientSettings } from '../../../../settings'
import type { SettingsPageProps } from '../registry'

export function CanvasPage(): JSX.Element {
  const snapToGrid = useClientSetting('snapToGrid')
  const placementPicker = useClientSetting('placementPicker')
  const gridStyle = useClientSetting('canvasGridStyle')

  return (
    <div className="flex flex-col gap-1">
      <SettingRow label="Snap to grid" description="Align panels to the grid while dragging and resizing. Hold Alt to bypass.">
        <Toggle checked={snapToGrid} onChange={(v) => setClientSetting('snapToGrid', v)} />
      </SettingRow>
      <SettingRow
        label="Recommend where new things go"
        description="When you create a panel, a note or an area by key or from the toolbar, show numbered spots to pick from. Off places them automatically."
      >
        <Toggle checked={placementPicker} onChange={(v) => setClientSetting('placementPicker', v)} />
      </SettingRow>
      <SettingRow label="Grid style">
        <Select
          value={gridStyle}
          onChange={(v) => setClientSetting('canvasGridStyle', v as ClientSettings['canvasGridStyle'])}
          options={[
            { value: 'dots', label: 'Dots' },
            { value: 'lines', label: 'Grid lines' },
            { value: 'none', label: 'None' },
          ]}
        />
      </SettingRow>
    </div>
  )
}

export function WorkspaceCanvasPage({ workspaceId }: SettingsPageProps): JSX.Element | null {
  const relationsEnabled = useWorkspaceSetting(workspaceId, 'panelRelationsEnabled')
  if (!workspaceId) return null
  return (
    <div className="flex flex-col gap-1">
      <SettingRow
        label="Context connections"
        description="Connect panels, notes, skills and areas so their context flows into agent prompts. Existing connections are kept while off."
      >
        <Toggle
          checked={relationsEnabled}
          onChange={(v) => { void setWorkspaceSetting(workspaceId, 'panelRelationsEnabled', v).catch(() => {}) }}
        />
      </SettingRow>
    </div>
  )
}
