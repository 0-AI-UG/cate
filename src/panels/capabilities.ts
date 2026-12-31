// Every capability declaration a client builds its typed proxies from, handed
// to each connection by the shell's boot. The one place: a module that
// registers a capability adds it here, and the checks below fail to compile
// until it does.

import type { WorkspaceCapabilityRegistry, MachineCapabilityRegistry } from '@kernel/rpc/contract'
import { apiCapability } from '@kernel/api/contract/capability'
import { settingsCapability } from '@kernel/settings/contract/capability'
import { runtimeCapability } from '@runtime/daemon/contract/capability'
import { pairingCapability } from '@runtime/pairing/contract/capability'
import { powerCapability } from '@runtime/power/contract/capability'
import { pushCapability } from '@runtime/push/contract/capability'
import { tunnelCapability } from '@runtime/tunnel/contract/capability'
import { workspacesCapability } from '@runtime/workspaces/contract/capability'
import { documentCapability, presenceCapability } from '@workspace/document/contract/capability'
import { workspaceCapability } from '@workspace/lifecycle/contract/capability'
import { fileCapability, searchCapability } from '@workspace/files/contract/capability'
import { vcsCapability } from '@workspace/repository/contract/capability'
import { skillsCapability } from '@workspace/skills/contract/capability'
import { notificationsCapability } from '@workspace/notifications/contract/capability'
import { agentClisCapability } from '@services/agents/contract/clisCapability'
import { githubCapability } from '@workspace/repository/contract/githubCapability'
import { agentsCapability } from '@services/agents/contract/capability'
import { browserDataCapability } from '@services/browser/contract/capability'
import { processCapability } from '@services/terminal/contract/capability'
import { sessionCapability, surfaceCapability } from '@panels/framework/contract/capability'

/** What the machine's channel serves. */
export const MACHINE_CAPABILITIES = [
  runtimeCapability,
  workspacesCapability,
  settingsCapability,
  pairingCapability,
  pushCapability,
  powerCapability,
  tunnelCapability,
  agentClisCapability,
  githubCapability,
] as const

/** What a workspace's channel serves. */
export const WORKSPACE_CAPABILITIES = [
  apiCapability,
  documentCapability,
  presenceCapability,
  workspaceCapability,
  fileCapability,
  searchCapability,
  vcsCapability,
  skillsCapability,
  notificationsCapability,
  agentsCapability,
  browserDataCapability,
  processCapability,
  sessionCapability,
  surfaceCapability,
] as const

type Unlisted =
  | Exclude<keyof MachineCapabilityRegistry, (typeof MACHINE_CAPABILITIES)[number]['name']>
  | Exclude<keyof WorkspaceCapabilityRegistry, (typeof WORKSPACE_CAPABILITIES)[number]['name']>

// A registered capability missing from its list names itself in this error.
const complete: [Unlisted] extends [never] ? true : { missing: Unlisted } = true
void complete
