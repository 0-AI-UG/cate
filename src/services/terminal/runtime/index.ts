export {
  createTerminalService,
  nodePtySpawn,
  TERMINAL_LINK_ENV,
  type TerminalService,
  type TerminalServiceDeps,
  type TerminalSettingsReader,
  type TerminalSettingValues,
  type PtyProcess,
  type PtySpawner,
  type ResolvedShell,
  type ViewerSink,
} from './terminalService'
export { processCapabilityImpl } from './capability'
export type {
  ActivityObserver,
  ProgramStatusObserver,
  ActivityScan,
  EnvContributor,
  ExitObserver,
  InputObserver,
  LaunchCommand,
  LaunchPlan,
  LaunchResolver,
  OutputObserver,
  SpawnInfo,
} from './extensions'
export { PATH_FIRST_ENV } from './shellStart'
export { createCateCliRuntime, pathKey, prependPath, type CateCliRuntime, type CateCliRuntimeDeps } from './cateCli'
export { applyLoginEnv, captureLoginEnv, sanitizeEnv, LOGIN_ENV_MARKER } from './loginEnv'
export { resolveShell, isExecutable, type ResolvedShell as HostShell } from './shellResolver'
export { snapshotProcessTree, activityForPid, systemScanner, type ProcTree, type ProcessScanner } from './procScan'
export { PROGRAM_STATUS_REPLY, parseProgramStatus, type ProgramStatus } from './programStatus'
