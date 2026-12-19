import { describe, expect, it } from 'vitest'
import { passkeyRelyingParty, validatePasskeyRequest } from './passkeyPolicy'

describe('passkey relying party security', () => {
  it('allows the origin and registrable parent domains', () => {
    expect(passkeyRelyingParty('https://login.example.com')).toBe('login.example.com')
    expect(passkeyRelyingParty('https://login.example.com', 'example.com')).toBe('example.com')
    expect(passkeyRelyingParty('http://localhost:1234')).toBe('localhost')
  })
  it.each(['com', 'co.uk', 'github.io', 'other.com', 'example.com.evil.com', '', 'EXAMPLE.COM'])('rejects invalid RP %s', (rp) => {
    expect(() => passkeyRelyingParty('https://login.example.com', rp)).toThrow()
  })
  it.each(['http://example.com', 'file:///tmp/login.html', 'https://127.0.0.1'])('rejects non-domain/insecure origins %s', (origin) => {
    expect(() => passkeyRelyingParty(origin)).toThrow()
  })
  it('rejects private public suffixes even for their tenants', () => {
    expect(() => passkeyRelyingParty('https://tenant.github.io', 'github.io')).toThrow()
  })
  it('rejects malformed buffers and unsupported extensions', () => {
    expect(() => validatePasskeyRequest('get', { challenge: [] }, 'https://example.com')).toThrow()
    expect(() => validatePasskeyRequest('get', { challenge: 'YQ', extensions: { prf: {} } }, 'https://example.com')).toThrow()
  })
  const registration = {
    challenge: 'YQ', rp: { name: 'Example' }, user: { id: 'YQ', name: 'me', displayName: 'Me' },
    pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
  }
  it('refuses what it cannot honour instead of ignoring it', () => {
    const refused = (options: object) => () => validatePasskeyRequest('create', { ...registration, ...options }, 'https://example.com')
    expect(refused({ extensions: { credProps: true } })()).toMatchObject({ rpId: 'example.com' })
    for (const options of [{ attestation: 'enterprise' }, { extensions: { prf: {} } }, { extensions: { credProps: true, largeBlob: { support: 'required' } } }]) {
      expect(refused(options), JSON.stringify(options)).toThrow(expect.objectContaining({ name: 'NotSupportedError' }))
    }
  })
  it('bounds the size of a request', () => {
    const encoded = (length: number) => Buffer.alloc(length, 1).toString('base64url')
    const credentials = (length: number) => Array.from({ length }, () => ({ type: 'public-key', id: 'YQ' }))
    const create = (options: object) => () => validatePasskeyRequest('create', { ...registration, ...options }, 'https://example.com')
    expect(create({ challenge: encoded(65_536), excludeCredentials: credentials(256) })).not.toThrow()
    expect(create({ challenge: encoded(65_537) })).toThrow(TypeError)
    expect(create({ user: { ...registration.user, id: encoded(65) } })).toThrow(TypeError)
    expect(create({ excludeCredentials: credentials(257) })).toThrow(TypeError)
  })
})
