// React bindings of the canvas settings, for the desktop UI.

import { useSyncExternalStore } from 'react'
import type { ClientSettingKey, ClientSettings } from '../../../../settings'
import { canvasSetting, subscribeCanvasSettings } from './settings'

export function useCanvasSetting<K extends ClientSettingKey>(key: K): ClientSettings[K] {
  return useSyncExternalStore(subscribeCanvasSettings, () => canvasSetting(key))
}
