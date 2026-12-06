// What agents add to every panel label, registered into the client's slot by
// the workspace views: a detected agent's logo and name and the working
// shimmer. Everything else an agent shows is drawn
// inside its panel (the terminal's agent overlay).

import { useMemo } from 'react'
import { agentTitle } from '@services/agents/client'
import { useAgentInfoByPanel } from './useAgentPanels'

/** Agent status on every panel label: logo, working shimmer, title. */
export function useAgentPanelDecorations(workspaceId: string): Record<string, {
  logo: string | null
  logoAlt: string | null
  busy: boolean
  retitle: (title: string) => string
}> {
  const info = useAgentInfoByPanel(workspaceId)
  return useMemo(() => {
    const out: ReturnType<typeof useAgentPanelDecorations> = {}
    for (const [panelId, agent] of Object.entries(info)) {
      out[panelId] = {
        logo: agent.logo,
        logoAlt: agent.name,
        busy: agent.phase === 'running',
        retitle: (title) => agentTitle(title, agent.name),
      }
    }
    return out
  }, [info])
}
