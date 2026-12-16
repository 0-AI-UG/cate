// The canvas wallpaper row on the Appearance page: none, a bundled wallpaper
// or an uploaded image (`canvasBackgroundImagePath`, one per device).

import { SettingRow, Tooltip } from '../../../kernel/interaction'
import { setClientSetting, useClientSetting } from '../../../kernel/settings'
import { BUILTIN_WALLPAPER_PREFIX, BUILTIN_WALLPAPERS, canvasBackgroundPort } from '../../../client/layout/canvas'

export function WallpaperSetting(): JSX.Element {
  const wallpaper = useClientSetting('canvasBackgroundImagePath')
  const uploads = canvasBackgroundPort()
  const isUpload = !!wallpaper && !wallpaper.startsWith(BUILTIN_WALLPAPER_PREFIX)
  const set = (value: string) => setClientSetting('canvasBackgroundImagePath', value)

  const upload = async () => {
    const picked = await uploads?.pickImage()
    if (picked) set(picked)
  }

  return (
    <SettingRow label="Canvas wallpaper">
      <div className="flex flex-wrap items-center justify-end gap-2">
        <Swatch label="None" selected={!wallpaper} onClick={() => set('')} />
        {BUILTIN_WALLPAPERS.map((wp) => (
          <Swatch
            key={wp.id}
            label={wp.name}
            imageUrl={wp.thumbUrl}
            selected={wallpaper === `${BUILTIN_WALLPAPER_PREFIX}${wp.id}`}
            onClick={() => set(`${BUILTIN_WALLPAPER_PREFIX}${wp.id}`)}
          />
        ))}
        {uploads && <Swatch label={isUpload ? 'Custom' : 'Upload…'} selected={isUpload} onClick={() => void upload()} />}
      </div>
    </SettingRow>
  )
}

function Swatch({ label, selected, onClick, imageUrl }: {
  label: string
  selected: boolean
  onClick: () => void
  imageUrl?: string
}): JSX.Element {
  return (
    <Tooltip label={label}>
      <button
        type="button"
        onClick={onClick}
        aria-label={label}
        aria-pressed={selected}
        className={`relative h-12 w-20 shrink-0 overflow-hidden rounded-md border text-xs transition-colors ${
          selected ? 'border-focus-blue ring-2 ring-focus-blue' : 'border-subtle hover:border-strong'
        } ${imageUrl ? '' : 'bg-surface-5 text-muted hover:text-primary'}`}
        style={imageUrl ? { backgroundImage: `url("${imageUrl}")`, backgroundSize: 'cover', backgroundPosition: 'center' } : undefined}
      >
        {!imageUrl && <span className="flex h-full w-full items-center justify-center px-1 text-center">{label}</span>}
      </button>
    </Tooltip>
  )
}
