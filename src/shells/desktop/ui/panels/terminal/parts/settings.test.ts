import { expect, it } from 'vitest'
import { clientSettingsTable } from '../../../../settings'
import { terminalOptions } from './settings'

it('maps client settings to xterm options, with the one code font', () => {
  const options = terminalOptions({ ...clientSettingsTable.defaults, terminalOptionIsMeta: false })
  expect(options).toMatchObject({ macOptionIsMeta: false, minimumContrastRatio: 4.5, cursorBlink: false, fontSize: 12, fontFamily: expect.stringContaining('monospace') })
})
