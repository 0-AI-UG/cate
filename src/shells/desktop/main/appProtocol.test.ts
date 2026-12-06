import path from 'node:path'
import { describe, expect, it } from 'vitest'
import { appFileFor } from './appProtocol'

describe('appFileFor', () => {
  const root = path.resolve('/opt/cate/renderer')

  it('maps app URLs into the renderer folder', () => {
    expect(appFileFor(root, 'cate-app://app/index.html?window=main')).toBe(path.join(root, 'index.html'))
    expect(appFileFor(root, 'cate-app://app/assets/a%20b.js')).toBe(path.join(root, 'assets/a b.js'))
  })

  it('refuses other origins and escapes', () => {
    expect(appFileFor(root, 'cate-app://other/index.html')).toBeNull()
    expect(appFileFor(root, 'cate-app://app/..%2F..%2Fetc/passwd')).toBeNull()
    expect(appFileFor(root, 'cate-app://app/')).toBeNull()
    expect(appFileFor(root, 'not a url')).toBeNull()
  })
})
