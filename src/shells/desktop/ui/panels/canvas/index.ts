import { registerPanelClose } from '@client/host'
import { registerPanelView } from '../../client/host/views'
import { canvasHolds } from './close'

registerPanelView('canvas', () => import('./CanvasPanelView'))
registerPanelClose('canvas', { holds: canvasHolds })

export type { CanvasCloseChoice } from './close'
