// The desktop UI's controls are drawn by the shared pieces, so each looks and
// answers the same and shows the same keys:
// - every menu by Menu.tsx (`MenuList`, `MenuButton`) or ContextMenu.tsx
//   (`showContextMenu`), every "⋯" by `MoreButton` / `MoreIcon`;
// - every hover label by `Tooltip`, and every key a label shows comes from an
//   action (`action`: its current binding) or a fixed `StoredShortcut`
//   (`keys`), drawn as key caps (`ActionKeys` / `Keys`). Label text never
//   spells a key, and a button never carries a native `title`;
// - every button that is only an icon by `IconButton`, and every text field by
//   the shared fields (`TextInput`, `NumberInput`, `SearchField`,
//   `PaletteTextInput`, `ListField`, `InlineEditInput`), every slider by `Slider`.
// These checks keep a hand-drawn menu, a second three-dots icon, a native
// tooltip or a hard-coded key from coming back.

import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join, relative, sep } from 'node:path'
import { expect, it } from 'vitest'

const SHELL = join(__dirname, '..', '..', '..')
const UI = join(SHELL, 'ui')

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name)
    if (statSync(path).isDirectory()) return sources(path)
    return /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : []
  })
}

const read = (root: string) => sources(root).map((path) => ({
  path: relative(root, path).split(sep).join('/'),
  text: readFileSync(path, 'utf8'),
}))
const ui = read(UI)
/** The renderer draws window chrome with the same pieces. */
const views = [...ui, ...read(join(SHELL, 'renderer')).map((file) => ({ ...file, path: `renderer/${file.path}` }))]

/** The attributes of each `<tag ...>` opening element (braces balanced). */
function openingTags(text: string, tag: RegExp): { line: number; attrs: string; end: number }[] {
  const out: { line: number; attrs: string; end: number }[] = []
  for (const match of text.matchAll(tag)) {
    let i = match.index! + match[0].length
    let depth = 0
    let quote: string | null = null
    for (; i < text.length; i++) {
      const c = text[i]
      if (quote) { if (c === quote) quote = null }
      else if (c === '"' || (depth > 0 && (c === "'" || c === '`'))) quote = c
      else if (c === '{') depth++
      else if (c === '}') depth--
      else if (c === '>' && depth === 0) break
    }
    out.push({ line: text.slice(0, match.index).split('\n').length, attrs: text.slice(match.index! + match[0].length, i), end: i })
  }
  return out
}

/** Places whose control is part of a drawing of its own: the address bar, the
 *  row that types a machine; controls drawn on an image or the canvas, window
 *  chrome, a tab that is only its favicon, and the marks inside a row. */
const OWN_FIELDS = ['app/remote/InlinePickerInput.tsx', 'panels/browser/BrowserView.tsx']
const OWN_ICON_BUTTONS = [
  'app/onboarding/OnboardingTour.tsx', 'app/sidebar/ShareSlot.tsx', 'app/sidebar/WorkspaceRow.tsx',
  'client/layout/canvas/CanvasToolbar.tsx', 'client/layout/canvas/ScreenshotDrawing.tsx', 'client/layout/canvas/ScreenshotsButton.tsx',
  'panels/browser/parts/BrowserTabStrip.tsx', 'panels/terminal/AgentStatusLine.tsx', 'services/agents/AgentFlyout.tsx',
  'workspace/relations/RelationRemoveMark.tsx', 'renderer/WindowChrome.tsx',
]

it('draws text fields and sliders only with the shared ones', () => {
  const offenders = views.flatMap(({ path, text }) => path.startsWith('kernel/interaction/') || OWN_FIELDS.includes(path) ? [] :
    openingTags(text, /<input(?=[\s>])/g)
      .filter(({ attrs }) => !/\stype="(file|color)"/.test(attrs))
      .map(({ line }) => `${path}:${line}`))
  expect(offenders).toEqual([])
})

it('draws icon buttons only with IconButton', () => {
  // A labelled button around one icon, or a choice of two.
  const icon = '<[A-Z]\\w*\\s[^<>]*size=\\{[^<>]*/>'
  const only = new RegExp(`^>\\s*(${icon}|\\{[^<>{}]*\\? ${icon}\\s*: ${icon}\\})\\s*</button>`)
  const offenders = views.flatMap(({ path, text }) => path.startsWith('kernel/interaction/') || OWN_ICON_BUTTONS.includes(path) ? [] :
    openingTags(text, /<button(?=[\s>])/g)
      .filter(({ attrs, end }) => /\saria-label=/.test(attrs) && only.test(text.slice(end)))
      .map(({ line }) => `${path}:${line}`))
  expect(offenders).toEqual([])
})

it('draws menu rows only in MenuList', () => {
  // A JSX attribute (` role="menu"`), not a selector (`[role="menu"]`).
  const menuRole = /\srole=\{?["'](menu|menuitem|menuitemcheckbox|menuitemradio)["']/
  const offenders = ui.filter(({ path, text }) => path !== 'kernel/interaction/components/Menu.tsx' && menuRole.test(text))
  expect(offenders.map(({ path }) => path)).toEqual([])
})

it('draws the three dots only in MoreButton', () => {
  const dots = /\b(Ellipsis|EllipsisVertical|MoreHorizontal|MoreVertical)\b[^\n]*from 'lucide-react'|import \{[^}]*\b(Ellipsis|EllipsisVertical|MoreHorizontal|MoreVertical)\b[^}]*\} from 'lucide-react'/
  const offenders = ui.filter(({ path, text }) => path !== 'kernel/interaction/components/MoreButton.tsx' && dots.test(text))
  expect(offenders.map(({ path }) => path)).toEqual([])
})

it('labels buttons with Tooltip, never a native title', () => {
  const offenders = views.flatMap(({ path, text }) =>
    openingTags(text, /<(button|Button|IconButton|a)(?=[\s>])/g)
      .filter(({ attrs }) => /\stitle=/.test(attrs))
      .map(({ line }) => `${path}:${line}`))
  expect(offenders).toEqual([])
})

it('never spells a key in a control label', () => {
  // Keys come from `action` / `keys` (key caps), so they follow Settings.
  const key = /(\((Esc|Escape|Enter|Return|Tab)\)|[⌘⌥⇧⌃]|\b(Ctrl|Cmd|Shift|Alt)\+)/
  const labelled = /\b(label|title|tooltip|aria-label)=(?:\{\s*)?(["'`])([^"'`\n]*)\2/g
  const offenders = views.flatMap(({ path, text }) =>
    openingTags(text, /<(Tooltip|IconButton|SidebarHeaderButton|MoreButton|MenuButton|PopoverButton|DropdownSelect|CanvasToolbarButton|button|Button|a)(?=[\s>])/g)
      .filter(({ attrs }) => [...attrs.matchAll(labelled)].some((match) => key.test(match[3])))
      .map(({ line }) => `${path}:${line}`))
  expect(offenders).toEqual([])
})
