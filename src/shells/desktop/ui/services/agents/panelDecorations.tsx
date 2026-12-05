// What agents add to every panel label, registered into the client's slot by
// the workspace views: a detected agent's logo and name, the working shimmer
// and the waiting-for-input attention. Everything else an agent shows is drawn
// inside its panel (the terminal's agent overlay).

import { useMemo } from 'react'
import { agentInfoTitle } from './panelInfo'
import { useAgentInfoByPanel } from './useAgentPanels'

/** Agent status on every panel label: logo, working shimmer, awaiting-input color, title. */
export function useAgentPanelDecorations(workspaceId: string): Record<string, {
  logo: string | null
  logoAlt: string | null
  attention: boolean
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
        attention: agent.status === 'waitingForInput',
        busy: agent.status === 'running',
        retitle: (title) => agentInfoTitle(title, agent),
      }
    }
    return out
  }, [info])
}
