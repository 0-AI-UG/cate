// Canvas pages: this device's (ui/client/layout's canvas slice) and the
// workspace's (`panelRelationsEnabled` from workspace/relations).

import { MAX_SPOTS } from '@workspace/canvas/contract'
import { SettingRow, Select, Slider, Toggle } from '../../../kernel/interaction'
import { setClientSetting, setWorkspaceSetting, useClientSetting, useWorkspaceSetting } from '../../../kernel/settings'
import type { ClientSettings } from '../../../../settings'
import type { SettingsPageProps } from '../registry'

export function CanvasPage(): JSX.Element {
  const snapToGrid = useClientSetting('snapToGrid')
  const placementSpots = useClientSetting('placementSpots')
  const gridStyle = useClientSetting('canvasGridStyle')

  return (
    <div className="flex flex-col gap-1">
      <SettingRow label="Snap to grid" description="Align panels to the grid while dragging and resizing. Hold Alt to bypass.">
        <Toggle checked={snapToGrid} onChange={(v) => setClientSetting('snapToGrid', v)} />
      </SettingRow>
      <SettingRow
        label="Recommended spots"
        description="How many spots to pick from when you add something by key or from the toolbar. 1 uses the best spot, 0 lets you click where it goes."
      >
        <Slider
          value={placementSpots}
          onChange={(v) => setClientSetting('placementSpots', v)}
          min={0}
          max={MAX_SPOTS}
          step={1}
          format={(v) => v === 0 ? 'None' : v === 1 ? 'Best spot' : String(v)}
        />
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
