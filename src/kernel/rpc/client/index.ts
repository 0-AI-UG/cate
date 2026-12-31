export { RpcClient, DEFAULT_TIMEOUT_MS, type RpcClientOptions, type RpcClientState, type CallSpec, type ReadyInfo } from './client'
export { createCapabilityProxy, createMachineProxy, createWorkspaceProxy } from './proxy'
export {
  setWorkspaceResolver,
  setMachineResolver,
  workspaceFor,
  tryWorkspaceFor,
  machineFor,
  tryMachineFor,
  notifyProxiesChanged,
  subscribeProxies,
  proxiesVersion,
  type WorkspaceResolver,
  type MachineResolver,
} from './slot'
export { mirrorChannel, type ChannelMirror } from './channel'
