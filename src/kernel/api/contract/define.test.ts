import { describe, expect, it } from 'vitest'
import {
  ArgError,
  arr,
  bool,
  cateApiTimeoutMs,
  cliAccessDenied,
  cliOptInsOf,
  custom,
  DEFAULT_API_TIMEOUT_MS,
  defineCateApi,
  defineCliOptIn,
  indexCateApi,
  num,
  obj,
  oneOf,
  opt,
  panel,
  record,
  str,
  validateCateArgs,
} from '../contract'
import { versionApi } from './api'

// An opt-in as a module declares it (the kernel knows none).
const NOTIFY = defineCliOptIn({ key: 'cliNotifyEnabled', code: 'notify-disabled', label: 'Notifications', detail: 'notify' })

const demo = defineCateApi(
  'demo',
  {
    run: {
      access: 'control',
      handler: 'service',
      args: {
        text: str.nonEmpty(),
        count: opt(num.int().min(1).max(5), 2),
        mode: opt(oneOf('a', 'b')),
        flags: opt(arr(bool)),
        point: opt(obj({ x: num, y: num })),
        map: opt(record(str)),
        target: opt(custom('id or [x,y]', (v): v is number => typeof v === 'number')),
        panelId: opt(panel('terminal')),
      },
      timeoutMs: (args) => args.count * 1_000,
    },
    'note.add': { access: 'read', handler: 'session', args: { body: str } },
    loose: { access: 'read', handler: 'session', extraArgs: true, args: { tabId: str } },
  },
)

describe('defineCateApi', () => {
  it('names methods and derives the session panel type', () => {
    expect(demo.methods.run.method).toBe('cate.demo.run')
    expect(demo.methods['note.add'].method).toBe('cate.demo.note.add')
    expect(demo.methods['note.add'].panelType).toBe('demo')
    expect(demo.methods.run.panelType).toBeUndefined()
    expect(versionApi.methods.version.method).toBe('cate.version')
  })

  it('lists the methods\' opt-ins', () => {
    const api = defineCateApi('own', {
      special: { access: 'control', handler: 'service', optIn: NOTIFY },
    })
    expect(api.methods.special.optIn).toBe(NOTIFY)
    expect(cliOptInsOf([demo, api])).toEqual([NOTIFY])
  })

  it('rejects malformed declarations', () => {
    expect(() => defineCateApi('Bad', {})).toThrow(/namespace/)
    expect(() => defineCateApi('x', { 'a..b': { access: 'read', handler: 'service' } })).toThrow(/method name/)
    expect(() => defineCateApi('x', { a: { access: 'read', handler: 'service', target: 'auto' } })).toThrow(/session methods only/)
    expect(() => defineCateApi('x', { a: { access: 'read', handler: 'session', args: { panelId: str } } })).toThrow(/reserved/)
    expect(() => defineCateApi('x', { a: { access: 'read', handler: 'service', args: { a: str.rest(), b: str.rest() } } })).toThrow(/one rest/)
  })

  it('refuses duplicate method names across namespaces', () => {
    expect(() => indexCateApi([demo, demo])).toThrow(/duplicate/)
    expect(indexCateApi([demo, versionApi]).get('cate.version')).toBe(versionApi.methods.version)
  })

  it('computes timeouts from the spec', () => {
    expect(cateApiTimeoutMs(demo.methods.run, { count: 3 })).toBe(3_000)
    expect(cateApiTimeoutMs(demo.methods['note.add'], {})).toBe(DEFAULT_API_TIMEOUT_MS)
  })
})

describe('argument validation', () => {
  const run = demo.methods.run

  it('applies defaults and keeps valid values', () => {
    expect(validateCateArgs(run, { text: 'hi' })).toEqual({ text: 'hi', count: 2 })
    expect(validateCateArgs(run, {
      text: 'hi', count: 5, mode: 'b', flags: [true], point: { x: 1, y: 2 }, map: { a: 'b' }, target: 4, panelId: 'abc',
    })).toMatchObject({ count: 5, mode: 'b', flags: [true], point: { x: 1, y: 2 }, target: 4 })
  })

  it.each([
    [{}, /missing text/],
    [{ text: '  ' }, /non-empty/],
    [{ text: 1 }, /string/],
    [{ text: 'x', count: 1.5 }, /integer/],
    [{ text: 'x', count: 9 }, /<= 5/],
    [{ text: 'x', mode: 'c' }, /a\|b/],
    [{ text: 'x', flags: ['y'] }, /flags\[0\]/],
    [{ text: 'x', point: { x: 1 } }, /missing point\.y/],
    [{ text: 'x', map: { a: 1 } }, /map\.a/],
    [{ text: 'x', target: 'no' }, /id or \[x,y\]/],
    [{ text: 'x', panelId: '' }, /non-empty/],
    [{ text: 'x', other: 1 }, /unknown argument other/],
  ])('rejects %j', (args, message) => {
    expect(() => validateCateArgs(run, args)).toThrow(ArgError)
    expect(() => validateCateArgs(run, args)).toThrow(message)
  })

  it('passes undeclared keys through only with extraArgs', () => {
    expect(validateCateArgs(demo.methods.loose, { tabId: 't', emit: false })).toEqual({ tabId: 't', emit: false })
    expect(() => validateCateArgs(demo.methods['note.add'], { body: 'b', emit: false })).toThrow(/unknown/)
  })
})

describe('cliAccessDenied', () => {
  const settings = (values: Record<string, unknown>) => (key: string) => values[key]

  it('requires the master switch', () => {
    expect(cliAccessDenied('read', settings({ cliControlEnabled: true }))).toMatch(/^cli-disabled/)
    expect(cliAccessDenied('read', settings({ cliEnabled: true }))).toBeNull()
  })

  it('requires the control switch for control methods', () => {
    expect(cliAccessDenied('control', settings({ cliEnabled: true }))).toBe(
      'cli-control-disabled: enable Allow control in Cate Settings → CLI',
    )
    expect(cliAccessDenied('control', settings({ cliEnabled: true, cliControlEnabled: true }))).toBeNull()
  })

  it('needs the opt-in on top of the access switches', () => {
    const check = (values: Record<string, unknown>) => cliAccessDenied('control', settings({ cliEnabled: true, ...values }), NOTIFY)
    expect(check({ cliControlEnabled: true, cliNotifyEnabled: true })).toBeNull()
    expect(check({ cliNotifyEnabled: true })).toMatch(/^cli-control-disabled/)
    expect(check({ cliControlEnabled: true })).toBe('notify-disabled: enable Notifications in Cate Settings → CLI')
  })
})
