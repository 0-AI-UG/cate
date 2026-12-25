import { expect, it } from 'vitest'
import { clientSettingsTable } from '../../../../settings'
import { terminalOptions } from './settings'

const withFont = (editorFontFamily: string, editorFontSize: number) =>
  terminalOptions({ ...clientSettingsTable.defaults, editorFontFamily, editorFontSize })

it('uses the font of the editor, or the default one while none is set', () => {
  expect(withFont(' Fira Code ', 15)).toMatchObject({ fontFamily: 'Fira Code', fontSize: 15 })
  expect(withFont('  ', Number.NaN)).toMatchObject({ fontFamily: expect.stringContaining('monospace'), fontSize: 13 })
})

it('maps client settings to xterm options', () => {
  const options = terminalOptions({ ...clientSettingsTable.defaults, terminalOptionIsMeta: false })
  expect(options).toMatchObject({ macOptionIsMeta: false, minimumContrastRatio: 4.5, cursorBlink: false, fontSize: 12 })
})
