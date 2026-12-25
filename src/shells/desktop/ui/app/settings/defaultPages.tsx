// The settings pages, registered at start.

import { Bot, GitBranch, Keyboard, Palette, Settings2, Share, SlidersHorizontal, Wrench } from 'lucide-react'
import { AppearancePage } from './pages/AppearancePage'
import { AdvancedPage, GeneralPage, InputPage } from './pages/clientPages'
import { AgentsPage, SharingPage, SourceControlPage, ToolsPage } from './pages/machinePages'
import { registerSettingsPage, type SettingsPage } from './registry'

export const DEFAULT_SETTINGS_PAGES: readonly SettingsPage[] = [
  // A computer's workspaces.
  { id: 'agents', title: 'Agents', scope: 'machine', icon: Bot, order: 0, component: AgentsPage },
  { id: 'source-control', title: 'Source control', scope: 'machine', icon: GitBranch, order: 10, component: SourceControlPage },
  { id: 'tools', title: 'Tools', scope: 'machine', icon: Wrench, order: 20, component: ToolsPage },
  { id: 'sharing', title: 'Sharing', scope: 'machine', icon: Share, order: 30, component: SharingPage },
  // The person's own.
  { id: 'general', title: 'General', scope: 'client', icon: Settings2, order: 0, component: GeneralPage },
  { id: 'appearance', title: 'Appearance', scope: 'client', icon: Palette, order: 10, component: AppearancePage },
  { id: 'input', title: 'Input', scope: 'client', icon: Keyboard, order: 20, component: InputPage },
  { id: 'advanced', title: 'Advanced', scope: 'client', icon: SlidersHorizontal, order: 30, component: AdvancedPage },
]

export function registerDefaultSettingsPages(): () => void {
  const offs = DEFAULT_SETTINGS_PAGES.map(registerSettingsPage)
  return () => { for (const off of offs) off() }
}
