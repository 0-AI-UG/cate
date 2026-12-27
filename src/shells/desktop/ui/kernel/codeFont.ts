// The one font of all code: editors and terminals. It is not a setting: a
// terminal's columns should take about the same width on every screen.

export interface CodeFont {
  fontSize: number
  fontFamily: string
}

export const CODE_FONT: CodeFont = { fontSize: 12, fontFamily: 'Menlo, Monaco, "Courier New", monospace' }
