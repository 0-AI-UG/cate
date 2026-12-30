import { describe, expect, it } from 'vitest'
import { permissionAsk, promptAsk } from './ask'

describe('a permission a client can give', () => {
  it('shows the whole command', () => {
    const command = `echo ${'long '.repeat(200)}&& rm -rf build`
    expect(permissionAsk('Bash', { command })).toEqual({ request: command })
  })

  it('shows the input of a tool Cate knows nothing about', () => {
    expect(permissionAsk('mcp__mail__send', { to: 'a' })).toMatchObject({ detail: expect.stringContaining('"to": "a"') })
  })

  it('has the command of the call Pi asks about', () => {
    const call = { name: 'bash', input: { command: 'rm -rf build' } }
    expect(promptAsk({ kind: 'confirm', title: 'Dangerous!' }, call)).toEqual({ request: 'rm -rf build', detail: 'Dangerous!' })
    expect(promptAsk({ kind: 'select', title: 'Run rm -rf build?', options: ['Yes', 'No'] }, call)).toEqual({ request: 'rm -rf build' })
  })

  it('is none when it takes another answer than yes or no', () => {
    expect(promptAsk({ kind: 'select', title: 'Which?', options: ['No', 'Yes'] }, null)).toBeUndefined()
    expect(promptAsk({ kind: 'input', title: 'Name?' }, null)).toBeUndefined()
  })
})
