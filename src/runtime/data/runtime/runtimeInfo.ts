import { writeJsonAtomic } from '@kernel/state/node'
import type { RuntimeInfo } from '../contract'
import { machinePaths } from './paths'

export async function writeRuntimeInfo(cateHomeDir: string, info: RuntimeInfo): Promise<void> {
  await writeJsonAtomic(machinePaths(cateHomeDir).runtimeInfo, info, { mode: 0o600 })
}
