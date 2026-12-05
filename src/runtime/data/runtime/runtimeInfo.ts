import { writeJsonAtomic } from '@kernel/state/node'
import type { RuntimeInfo } from '../contract'
import { dataPaths } from './paths'

export async function writeRuntimeInfo(dataDir: string, info: RuntimeInfo): Promise<void> {
  await writeJsonAtomic(dataPaths(dataDir).runtimeInfo, info, { mode: 0o600 })
}
