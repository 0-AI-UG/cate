// Desktop UI state of this device (ui-state.json): cosmetic and lifecycle
// state any view may keep, through the DeviceStore port.

export {
  createUiStateStore,
  installUiState,
  uiState,
  useUiState,
  setUiState,
  subscribeUiState,
  normalizeUiState,
  UI_STATE_DOCUMENT,
  TELEMETRY_NOTICE_VERSION,
  DEFAULT_UI_STATE,
  type UiStateStore,
  type UiStateValues,
  type UiStateSnapshot,
  type ScreenCorner,
  type UsageMetric,
  type UsageWindowDays,
} from './uiState'
