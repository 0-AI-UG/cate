import { describe, expect, it } from 'vitest'
import { toolName, toolRequest } from './tools'

describe('a tool call, whichever CLI makes it', () => {
  it.each([
    ['Bash', ['Bash', 'exec_command', 'bash', 'shell']],
    ['Edit', ['Edit', 'apply_patch', 'edit']],
    ['Read', ['Read', 'read', 'read_file']],
    ['Search', ['Grep', 'glob', 'find', 'ls']],
    ['Agent', ['Agent', 'Task', 'task', 'subagent', 'spawn_agent']],
    ['Question', ['AskUserQuestion', 'request_user_input', 'question']],
  ])('is called %s', (shared, names) => {
    expect(names.map(toolName)).toEqual(names.map(() => shared))
  })

  it('keeps the name of a tool only its owner knows', () => {
    expect(['mcp__github__create_issue', 'constructor', ' '].map(toolName)).toEqual(['mcp__github__create_issue', 'constructor', 'Tool'])
  })

  it('asks with its command, else with what it does to what', () => {
    expect(toolRequest('Bash', { command: ' rm -rf build ', description: 'Clean' })).toBe('rm -rf build')
    expect(toolRequest('Edit', { file_path: 'a.ts', new_string: 'x' })).toBe('Edit a.ts')
    expect(toolRequest('edit', { filepath: 'a.ts', diff: 'x' })).toBe('Edit a.ts')
    expect(toolRequest('apply_patch', { command: '*** Begin Patch\n*** Update File: a.ts\n@@\n*** Add File: b.ts\n+b\n*** End Patch' })).toBe('Edit a.ts, b.ts')
    expect(toolRequest('mcp__db__drop', {})).toBe('mcp__db__drop')
    expect(toolRequest(null, undefined)).toBeUndefined()
  })
})
