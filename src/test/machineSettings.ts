// Writes the machine's settings.json before its daemon starts, as a client
// setting them earlier would have (tests that start with network access on).

import fs from 'node:fs'
import { machinePaths } from '@runtime/data/runtime'
import type { MachineSettings } from '@panels/settings'

export function seedMachineSettings(cateHome: string, values: Partial<MachineSettings>): void {
  const paths = machinePaths(cateHome)
  fs.mkdirSync(paths.dir, { recursive: true, mode: 0o700 })
  fs.writeFileSync(paths.settings, `${JSON.stringify(values, null, 2)}\n`)
}
