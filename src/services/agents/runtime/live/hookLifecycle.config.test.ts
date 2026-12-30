import { expect, test } from 'vitest'
import { AGENT_HOOK_SPECS } from '../../contract'
import { AGENT_STATE_HOOKS, HOOK_LIFECYCLE_CASES, NATIVE_HOOK_KINDS, PI_MANUAL_COMPACTION_CASES, CONVERSATION_RESET_COMMANDS, selectHookLifecycleCases } from './hookLifecycle.config'

test('real CLI scenarios cover every hook Cate installs', () => {
  expect(Object.keys(HOOK_LIFECYCLE_CASES).sort()).toEqual(Object.keys(AGENT_HOOK_SPECS).sort())
  for (const [agent, spec] of Object.entries(AGENT_HOOK_SPECS)) {
    const exercised = new Set(Object.values(HOOK_LIFECYCLE_CASES[agent as keyof typeof HOOK_LIFECYCLE_CASES]).flat())
    for (const name of AGENT_STATE_HOOKS[agent as keyof typeof AGENT_STATE_HOOKS]) exercised.add(name)
    if (agent === 'pi') for (const scenario of PI_MANUAL_COMPACTION_CASES) for (const name of scenario.hooks) exercised.add(name)
    for (const name of exercised) expect(NATIVE_HOOK_KINDS[name], `normalized expectation: ${name}`).toBeDefined()
    const installed: string[] = []
    for (const file of spec.projectFiles ?? []) {
      if (!file.build) continue
      const content = file.build(null)!
      if (agent === 'opencode') {
        installed.push(...JSON.parse(content.match(/const TRACKED = new Set\((\[[^\n]+\])\)/)![1]))
      } else {
        installed.push(...[...content.matchAll(/pi\.on\("([^"]+)"/g)].map((match) => match[1]).filter((name) => !['tool_execution_update', 'agent_end'].includes(name)))
      }
    }
    for (const content of Object.values(spec.launcher?.files ?? {})) {
      installed.push(...[...content.matchAll(/hook_event_name: ([^,}]+)/g)].flatMap((match) => [...match[1].matchAll(/"(\w+)"/g)].map((name) => name[1])))
    }
    // What the module posts of its own, and the hooks it passes on.
    for (const content of Object.values(spec.module?.files ?? {})) {
      installed.push(...[...content.matchAll(/hook_event_name: "(\w+)"/g), ...content.matchAll(/on\("classic\.(\w+)"(?:(?!\n {2}on\()[\s\S])*?forward\(/g)].map((match) => match[1]))
    }
    expect([...exercised].sort(), agent).toEqual([...new Set(installed)].sort())
  }
})

test('unknown and empty lifecycle selections fail instead of silently skipping', () => {
  for (const selection of ['', 'edit,', 'interupt']) expect(() => selectHookLifecycleCases('codex', selection)).toThrow('Unknown hook lifecycle case')
  expect(selectHookLifecycleCases('codex', 'edit,resume')).toEqual(['edit', 'resume'])
})

test('every CLI runs the same native reset/switch contract in CI', () => {
  expect(Object.keys(CONVERSATION_RESET_COMMANDS).sort()).toEqual(Object.keys(AGENT_HOOK_SPECS).sort())
  for (const [agent, command] of Object.entries(CONVERSATION_RESET_COMMANDS)) {
    expect(command, agent).toMatch(/^\/\S+$/)
    expect(HOOK_LIFECYCLE_CASES[agent as keyof typeof HOOK_LIFECYCLE_CASES], agent).toHaveProperty('session-reset')
  }
})
