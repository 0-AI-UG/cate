import { expect, it } from 'vitest'
import { RpcError } from '@kernel/rpc/contract'
import { declareErrorWords, errorMessage } from './errorMessage'

it('puts runtime error codes in words, the modules\' declared ones included', () => {
  expect(errorMessage(new RpcError('untrusted', 'This workspace is not trusted'))).toBe('Trust this workspace on the computer it runs on first.')
  expect(errorMessage('oven-cold')).toBe('oven-cold')
  declareErrorWords({ 'oven-cold': 'Heat the oven first.' })
  expect(errorMessage('oven-cold')).toBe('Heat the oven first.')
  expect(errorMessage(new Error('oven-cold: it is at 20 degrees'))).toBe('Heat the oven first.')
  expect(errorMessage(new Error('Something else'))).toBe('Something else')
})

it('cleans wrappers and keeps the fallback for an empty error', () => {
  expect(errorMessage(new Error("Error invoking remote method 'x': Error: boom"))).toBe('boom')
  expect(errorMessage(null, 'Nope.')).toBe('Nope.')
})
