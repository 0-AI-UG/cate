import type { AgentId } from './registry'

export interface AgentSetupAuthentication {
  status: 'signed-in' | 'signed-out' | 'unknown'
  email?: string
  displayName?: string
  plan?: string
  method?: string
  detail?: string
}
/** An agent CLI as the computer has it: installed or not, and its account. */
export interface AgentCliInfo {
  agentId: AgentId
  displayName: string
  downloadUrl: string
  installation: { status: 'missing' | 'installed' | 'error'; version?: string; executable?: string; detail?: string }
  authentication: AgentSetupAuthentication
  canLogin: boolean
  canInstall: boolean
}
/** The agent CLIs of a computer, the same for all its workspaces. */
export interface AgentClisState {
  agents: AgentCliInfo[] | null
  /** Their installs and sign-ins, newest first. */
  operations: AgentSetupOperation[]
  error: string | null
}
/** A CLI as a workspace sees it. */
export interface AgentSetupInfo extends AgentCliInfo {
  /** Cate's hooks would run in the workspace's folder. */
  hooksReady: boolean
}
export interface AgentSetupSnapshot {
  agents: AgentSetupInfo[]
}
/** An install or sign-in of a CLI: one at a time for each on a computer. */
export interface AgentSetupOperation {
  id: string
  /** The workspace whose terminal it runs in, by its id on the computer. */
  workspaceId: string
  agentId: AgentId
  action: 'login' | 'install'
  status: 'running' | 'completed' | 'failed' | 'cancelled'
  panelId?: string
  message?: string
  startedAt: string
}

/** What a workspace can start: its computer's CLIs with what depends on its
 *  folder. Runtime-owned; clients only mirror this state. */
export interface AgentAvailability {
  snapshot: AgentSetupSnapshot | null
  types: import('./launch').AgentTypeInfo[]
  refreshing: boolean
  error: string | null
}
