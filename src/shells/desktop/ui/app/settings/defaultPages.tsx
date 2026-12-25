// The settings pages ui/app registers at start: its own slices, the pages
// of the modules below it (kernel/api, runtime/daemon, workspace/repository,
// services/agents) and the pages it hosts for slice owners without a page of
// their own yet (kernel/interaction, ui/client/layout, services/terminal,
// services/browser, panels/editor). The desktop shell registers General (0)
// and Updates (140) itself.

import { Bell, Bot, Code, FileText, GitBranch, Globe, Keyboard, LayoutDashboard, Palette, Power, Smartphone, SquareTerminal } from 'lucide-react'
import { CliSettingsPage } from '../../kernel/api'
import { AvailabilitySettings } from '../../runtime/daemon'
import { GitHubSettings, WorktreeSettings } from '../../workspace/repository'
import { AgentSetupSettings } from '../../services/agents'
import { selectWorkspace } from '../navigation'
import { useUIStore } from '../state/uiStore'
import { DevicesPage } from '../pairing/DevicesPage'
import { ComputerSettings } from './ComputerSettings'
import { AppearancePage } from './pages/AppearancePage'
import { CanvasPage } from './pages/CanvasPage'
import { ShortcutsPage } from './pages/ShortcutsPage'
import { BrowserPage, EditorPage, NotificationsPage, TerminalPage } from './pages/clientPages'
import { registerSettingsPage, type SettingsPage, type SettingsPageProps } from './registry'
import { openAgentSetupTerminal } from './agentSetupNavigation'

/** Agents and the GitHub account are the computer's, but it answers for them
 *  only through a workspace open on it. */
const NeedsWorkspace = ({ what }: { what: string }) => <p className="px-1.5 py-2 text-xs text-muted">Open a workspace on the computer to see {what}.</p>

function AgentsPage({ machine, workspaceId }: SettingsPageProps): JSX.Element {
  return (
    <ComputerSettings machine={machine}>
      {workspaceId
        ? <AgentSetupSettings machine={machine} workspaceId={workspaceId} onOpenSetupTerminal={(panelId) => openAgentSetupTerminal(workspaceId, panelId)} />
        : <NeedsWorkspace what="its agents" />}
    </ComputerSettings>
  )
}

/** The overlay shows the selected workspace, which may be another one. */
function showPullRequests(workspaceId: string): void {
  if (useUIStore.getState().selectedWorkspaceId !== workspaceId) void selectWorkspace(workspaceId)
  useUIStore.getState().openOverlay({ view: 'pullRequests' })
}

function SourceControlPage({ machine, workspaceId }: SettingsPageProps): JSX.Element {
  return (
    <ComputerSettings machine={machine}>
      <WorktreeSettings machine={machine} />
      {workspaceId
        ? <GitHubSettings workspaceId={workspaceId} onShowPullRequests={() => showPullRequests(workspaceId)} />
        : <NeedsWorkspace what="its GitHub account" />}
    </ComputerSettings>
  )
}

const CliPage = ({ machine }: SettingsPageProps) => <ComputerSettings machine={machine}><CliSettingsPage machine={machine} /></ComputerSettings>
const AvailabilityPage = ({ machine }: SettingsPageProps) => <ComputerSettings machine={machine}><AvailabilitySettings machine={machine} /></ComputerSettings>
const ComputerDevicesPage = (props: SettingsPageProps) => <ComputerSettings machine={props.machine}><DevicesPage {...props} /></ComputerSettings>

export const DEFAULT_SETTINGS_PAGES: readonly SettingsPage[] = [
  { id: 'appearance', title: 'Appearance', icon: Palette, order: 10, component: AppearancePage },
  { id: 'notifications', title: 'Notifications', icon: Bell, order: 20, component: NotificationsPage },
  { id: 'agents', title: 'Agents', icon: Bot, order: 30, component: AgentsPage },
  { id: 'cli', title: 'CLI', icon: Code, order: 40, component: CliPage },
  { id: 'terminal', title: 'Terminal', icon: SquareTerminal, order: 50, component: TerminalPage },
  { id: 'editor', title: 'Editor', icon: FileText, order: 60, component: EditorPage },
  { id: 'browser', title: 'Browser', icon: Globe, order: 70, component: BrowserPage },
  { id: 'canvas', title: 'Canvas', icon: LayoutDashboard, order: 80, component: CanvasPage },
  { id: 'source-control', title: 'Source control', icon: GitBranch, order: 90, component: SourceControlPage },
  { id: 'shortcuts', title: 'Shortcuts', icon: Keyboard, order: 100, component: ShortcutsPage },
  { id: 'availability', title: 'Availability', icon: Power, order: 110, component: AvailabilityPage },
  { id: 'devices', title: 'Devices', icon: Smartphone, order: 120, component: ComputerDevicesPage },
]

export function registerDefaultSettingsPages(): () => void {
  const offs = DEFAULT_SETTINGS_PAGES.map(registerSettingsPage)
  return () => { for (const off of offs) off() }
}
