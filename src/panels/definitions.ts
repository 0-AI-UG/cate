// Every panel type's definition, as data. Pure: each shell registers the list
// with the client core (`registerPanelDefinitions`); the contract test runs
// `definitionProblems` over it. Adding a type is one import and one entry.

import type { PanelType } from '@workspace/document/contract'
import type { AnyPanelDefinition } from './framework/contract'
import terminal from './terminal/definition'
import editor from './editor/definition'
import review from './review/definition'
import browser from './browser/definition'
import canvas from './canvas/definition'
import surface from './surface/definition'

export const PANEL_DEFINITIONS: readonly AnyPanelDefinition[] = [terminal, editor, review, browser, canvas, surface]

const byType = new Map<string, AnyPanelDefinition>(PANEL_DEFINITIONS.map((definition) => [definition.type, definition]))

export function panelDefinition(type: PanelType | string): AnyPanelDefinition | undefined {
  return byType.get(type)
}
