// secrets.json (0600): secret material, each owner its own top-level field.
// The machine's holds its key pair, a workspace's its browser passwords.

import { createJsonStateFile, type JsonStateFile } from '@kernel/state/node'
import { decodeKeyPair, encodeKeyPair, generateKeyPair, type KeyPair, type StoredKeyPair } from '../../security/contract'

export interface SecretsFile {
  machineKey?: StoredKeyPair
  [key: string]: unknown
}

export function openSecretsFile(file: string): JsonStateFile<SecretsFile> {
  return createJsonStateFile<SecretsFile>({
    file,
    defaults: {},
    normalize: (parsed) =>
      parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? { ...(parsed as SecretsFile) } : {},
    mode: 0o600,
  })
}

/** The machine's static key pair, created and written on first start. */
export async function ensureMachineKeyPair(secrets: JsonStateFile<SecretsFile>): Promise<KeyPair> {
  const existing = decodeKeyPair(secrets.get().machineKey)
  if (existing) return existing
  const created = generateKeyPair()
  secrets.update((current) => ({ ...current, machineKey: encodeKeyPair(created) }))
  await secrets.flushDurable()
  return created
}
