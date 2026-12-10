// The pairing payload (QR code) and the typed pairing code. Pure.

import { base32Decode, base32Encode } from '../../security/contract'

export type PairingMode = 'sameNetwork' | 'cateConnect'

export const PAIRING_SECRET_BYTES = 10
export const PAIRING_SECRET_TTL_MS = 10 * 60_000
const RUNTIME_ID_CHARS = 16
const SECRET_CHARS = 16
/** A secret's id: says which live secret a pairing attempt is for. */
export const SECRET_ID_CHARS = 4
const FINGERPRINT_CHARS = 20

export interface PairingPayload {
  runtimeId: string
  /** Fingerprint of the runtime's static key. */
  fingerprint: string
  secretId: string
  secret: Uint8Array
  mode: PairingMode
  /** LAN addresses (`host:port`) for clients that cannot use mDNS. */
  addresses: string[]
}

/** What a typed pairing code carries: no key fingerprint, no addresses. */
export interface PairingCode {
  runtimeId: string
  secretId: string
  secret: Uint8Array
}

export class PairingFormatError extends Error {}

const BASE32_RE = /^[a-z2-7]+$/

function checkBase32(value: string | undefined, length: number, what: string): string {
  if (!value || value.length !== length || !BASE32_RE.test(value)) throw new PairingFormatError(`invalid ${what}`)
  return value
}

function checkSecret(secret: Uint8Array): void {
  if (secret.length !== PAIRING_SECRET_BYTES) throw new PairingFormatError('invalid secret')
}

export function encodePairingUri(payload: PairingPayload): string {
  checkSecret(payload.secret)
  const params: Array<[string, string]> = [
    ['r', payload.runtimeId],
    ['k', payload.fingerprint],
    ['s', base32Encode(payload.secret)],
    ['i', checkBase32(payload.secretId, SECRET_ID_CHARS, 'secret id')],
    ['m', payload.mode],
    ['a', payload.addresses.join(',')],
  ]
  return `${PAIRING_WEB_LINK}${params.map(([key, value]) => `${key}=${encodeURIComponent(value)}`).join('&')}`
}

/** What the QR code holds: a universal link. The iOS app opens it straight
 *  into Join; without the app, the page there leads to the App Store and
 *  hands the same parameters to `cate://pair?`. The parameters ride in the
 *  fragment, which browsers never send, so the page's server never sees the
 *  secret. */
export const PAIRING_WEB_LINK = 'https://connect.cate.cero-ai.com/pair#'
/** The app's own scheme: the web page hands the parameters to it, for the
 *  desktop app and for an iOS app installed from that page. */
export const PAIRING_APP_LINK = 'cate://pair?'

const PAIRING_PREFIXES = [PAIRING_WEB_LINK, PAIRING_APP_LINK]

/** Whether `url` is a pairing link: the QR code's, or the app scheme's. */
export function isPairingLink(url: string): boolean {
  return PAIRING_PREFIXES.some((prefix) => url.startsWith(prefix))
}

// Parsed by hand: URL and URLSearchParams are not reliable on every JS engine a client runs on.
export function decodePairingUri(uri: string): PairingPayload {
  const prefix = PAIRING_PREFIXES.find((candidate) => uri.startsWith(candidate))
  if (!prefix) throw new PairingFormatError('not a cate pairing link')
  const params = new Map<string, string>()
  for (const part of uri.slice(prefix.length).split('&')) {
    const eq = part.indexOf('=')
    if (eq < 0) continue
    try {
      params.set(part.slice(0, eq), decodeURIComponent(part.slice(eq + 1)))
    } catch {
      throw new PairingFormatError('invalid escape in pairing link')
    }
  }
  const mode = params.get('m')
  if (mode !== 'sameNetwork' && mode !== 'cateConnect') throw new PairingFormatError('invalid mode')
  const secret = base32Decode(checkBase32(params.get('s'), SECRET_CHARS, 'secret'))
  return {
    runtimeId: checkBase32(params.get('r'), RUNTIME_ID_CHARS, 'runtime id'),
    fingerprint: checkBase32(params.get('k'), FINGERPRINT_CHARS, 'key fingerprint'),
    secretId: checkBase32(params.get('i'), SECRET_ID_CHARS, 'secret id'),
    secret,
    mode,
    addresses: (params.get('a') ?? '').split(',').filter((address) => address.length > 0),
  }
}

/** 36 base32 characters (runtimeId, secret id, then the secret) in dash-separated groups of four. */
export function formatPairingCode(code: PairingCode): string {
  checkSecret(code.secret)
  checkBase32(code.runtimeId, RUNTIME_ID_CHARS, 'runtime id')
  checkBase32(code.secretId, SECRET_ID_CHARS, 'secret id')
  const chars = code.runtimeId + code.secretId + base32Encode(code.secret)
  return chars.match(/.{4}/g)!.join('-')
}

/** Accepts any case and spacing; 0, 1 and 8 are read as o, l and b. */
export function parsePairingCode(text: string): PairingCode {
  const chars = text
    .toLowerCase()
    .replace(/[\s-]/g, '')
    .replace(/0/g, 'o')
    .replace(/1/g, 'l')
    .replace(/8/g, 'b')
  checkBase32(chars, RUNTIME_ID_CHARS + SECRET_ID_CHARS + SECRET_CHARS, 'pairing code')
  const secretAt = RUNTIME_ID_CHARS + SECRET_ID_CHARS
  return {
    runtimeId: chars.slice(0, RUNTIME_ID_CHARS),
    secretId: chars.slice(RUNTIME_ID_CHARS, secretAt),
    secret: base32Decode(chars.slice(secretAt)),
  }
}
