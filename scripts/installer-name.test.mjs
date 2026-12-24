// GitHub renames an uploaded file with spaces, so the update file would point to
// an installer that is not there.
import { readFileSync } from 'node:fs'
import { expect, it } from 'vitest'

it('names the Windows installer without spaces', () => {
  const config = readFileSync(new URL('../electron-builder.yml', import.meta.url), 'utf8')
  expect(config).toMatch(/^nsis:\r?\n(?: +.*\r?\n)*? +artifactName: \S+$/m)
})
