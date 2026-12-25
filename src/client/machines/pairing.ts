// Pairing with a machine: read the scanned link or typed code, let the shell
// reach the machine and pair where the device key lives (the proofs bind the
// one-time secret to that encrypted session), then remember the machine.
// Afterwards the device reconnects by key.

import { decodePairingUri, isPairingLink, parsePairingCode, PairingFormatError } from '@runtime/pairing/contract'
import { PairingError, pairingErrorMessage } from '@runtime/pairing/client'
import type { ShellTransports } from '@client/connections'
import type { MachineList } from './machineList'

/** The machine a pairing link (the QR code's, or `cate://pair?...`) or a typed
 *  code names. Throws PairingFormatError for anything else. */
export function pairingMachineId(text: string): string {
  const input = text.trim()
  return (isPairingLink(input) ? decodePairingUri(input) : parsePairingCode(input)).machineId
}

/** A message for a failed pairing. */
export function pairErrorMessage(err: unknown): string {
  if (err instanceof PairingFormatError) return 'That is not a Cate pairing code.'
  if (err instanceof PairingError) return pairingErrorMessage(err)
  // A shell that pairs in another process already sent the words.
  return err instanceof Error ? err.message : String(err)
}

export interface PairDeps {
  pair: NonNullable<ShellTransports['pair']>
  machines: Pick<MachineList, 'addPaired'>
}

/** Pairs with the machine behind `input` and adds it. Returns its key. */
export async function pairMachine(input: string, deps: PairDeps): Promise<string> {
  // A malformed code fails here, with a readable message, before any dial.
  const machineId = pairingMachineId(input)
  const paired = await deps.pair(input.trim())
  if (paired.machineId !== machineId) throw new PairingError('a different machine answered', 'fingerprint-mismatch')
  return deps.machines.addPaired(paired)
}
