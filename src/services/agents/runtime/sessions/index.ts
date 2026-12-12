import type { AgentSessionStores } from './types'
import { piSessionStore } from './pi'
import { claudeSessionStore } from './claude'
import { codexSessionStore } from './codex'
import { openCodeSessionStore } from './opencode'

/** CLI-specific session persistence behind one exhaustive runtime lookup. */
export const AGENT_SESSION_STORES: AgentSessionStores = {
  'claude-code': claudeSessionStore,
  codex: codexSessionStore,
  opencode: openCodeSessionStore,
  pi: piSessionStore,
}

export { createAgentTitleTracker } from './tracker'
