// The size of a new item of each kind, in canvas units.

import type { Size } from '@workspace/canvas/contract'
import { AREA_SIZE, NOTE_SIZE } from './areas'
import type { CanvasItemKind } from './schema'
import { SKILL_SIZE } from './skills'

export const ITEM_SIZE = { area: AREA_SIZE, note: NOTE_SIZE, skill: SKILL_SIZE } as const satisfies Record<CanvasItemKind, Size>
