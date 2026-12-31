import { describe, expect, it } from 'vitest'
import { answersAsk, covers, permissionAsk, planAsk, promptAsk, questionsAsk, type AgentAnswer, type AgentAskContent } from './ask'
import { normalizeAgentHookPayload } from './hooks'

describe('a permission a client can give', () => {
  it('shows the whole command', () => {
    const command = `echo ${'long '.repeat(200)}&& rm -rf build`
    expect(permissionAsk('Bash', { command })).toEqual({ kind: 'permission', request: command })
  })

  it('shows the input of a tool Cate knows nothing about', () => {
    expect(permissionAsk('mcp__mail__send', { to: 'a' })).toMatchObject({ detail: expect.stringContaining('"to": "a"') })
  })

  it('has the command of the call Pi asks about', () => {
    const call = { name: 'bash', input: { command: 'rm -rf build' } }
    expect(promptAsk({ kind: 'confirm', title: 'Dangerous!' }, call)).toEqual({ kind: 'permission', request: 'rm -rf build', detail: 'Dangerous!' })
    expect(promptAsk({ kind: 'select', title: 'Run rm -rf build?', options: ['Yes', 'No'] }, call)).toEqual({ kind: 'permission', request: 'rm -rf build' })
  })
})

describe('questions', () => {
  it('are read from any CLI\'s question tool', () => {
    expect(questionsAsk({ questions: [
      { question: 'Which color?', header: 'Color', multiSelect: false, options: [{ label: 'Red', description: 'Warm' }, { label: 'Blue', description: '' }] },
      { question: 'Which rooms?', multiple: true, custom: false, options: [{ label: 'Hall' }] },
      { question: 'Which name?', options: null },
    ] })).toEqual({ kind: 'questions', questions: [
      { question: 'Which color?', header: 'Color', options: [{ label: 'Red', description: 'Warm' }, { label: 'Blue' }], own: true },
      { question: 'Which rooms?', options: [{ label: 'Hall' }], multiple: true },
      { question: 'Which name?', options: [], own: true },
    ] })
  })

  it('are only for the terminal when one is secret or says nothing', () => {
    expect(questionsAsk({ questions: [{ question: 'Name?' }, { question: 'Password?', isSecret: true }] })).toBeUndefined()
    expect(questionsAsk({ questions: [{ question: ' ' }] })).toBeUndefined()
    expect(questionsAsk({ questions: [] })).toBeUndefined()
  })

  it('are what else Pi\'s extensions ask, with the call they ask about', () => {
    expect(promptAsk({ kind: 'select', title: 'Which?', options: ['No', 'Yes'] }, { name: 'bash', input: { command: 'make' } }))
      .toEqual({ kind: 'questions', questions: [{ question: 'Which?', options: [{ label: 'No' }, { label: 'Yes' }] }], detail: 'make' })
    expect(promptAsk({ kind: 'input', title: 'Name?' }, null)).toEqual({ kind: 'questions', questions: [{ question: 'Name?', options: [], own: true }] })
    expect(promptAsk({ kind: 'editor', title: 'Text?' }, null)).toBeUndefined()
  })
})

describe('an answer', () => {
  const asks: Record<string, AgentAskContent> = {
    permission: permissionAsk('Bash', { command: 'make' })!,
    always: permissionAsk('Bash', { command: 'make' }, 'The command make')!,
    plan: planAsk('# Paint')!,
    one: questionsAsk({ questions: [{ question: 'Which?', options: [{ label: 'Red' }], custom: false }] })!,
    several: questionsAsk({ questions: [{ question: 'Which?', multiple: true, options: [{ label: 'Red' }, { label: 'Blue' }] }, { question: 'Name?' }] })!,
  }
  const allow: AgentAnswer = { kind: 'allow' }, always: AgentAnswer = { kind: 'allow', always: true }, deny: AgentAnswer = { kind: 'deny' }
  const revise = (text: string): AgentAnswer => ({ kind: 'revise', text })
  const say = (...answers: string[][]): AgentAnswer => ({ kind: 'answers', answers })

  it.each<[string, AgentAnswer[], unknown[]]>([
    ['permission', [allow, deny], [always, revise('no'), say(['Red']), 'allow', null]],
    ['always', [allow, always, deny], [revise('no')]],
    ['plan', [allow, revise('blue')], [always, deny, revise(' '), say(['Red'])]],
    ['one', [say(['Red'])], [allow, deny, say(['Green']), say([]), say(['Red', 'Red']), say(['Red'], ['Red']), { kind: 'answers' }, { kind: 'answers', answers: ['Red'] }]],
    ['several', [say(['Red', 'Blue'], ['Sky']), say(['Green'], ['Sky'])], [say(['Red']), say(['Red'], []), say(['Red'], [' '])]],
  ])('fits what is asked: %s', (ask, fit, unfit) => {
    for (const answer of fit) expect([answer, answersAsk(asks[ask], answer)]).toEqual([answer, true])
    for (const answer of unfit) expect([answer, answersAsk(asks[ask], answer as AgentAnswer)]).toEqual([answer, false])
  })
})

describe('what is allowed from now on', () => {
  it('is said for a rule', () => {
    expect(covers('Bash', 'npm test:*')).toBe('Commands that start with npm test')
    expect(covers('bash', 'touch *')).toBe('Commands that start with touch')
    expect(covers('Bash', 'make')).toBe('The command make')
    expect(covers('Bash')).toBe('Every use of Bash')
    expect(covers('Read', '//tmp/**')).toBe('Read //tmp/**')
  })

  const always = (agentId: 'claude-code' | 'codex' | 'opencode', payload: object) => {
    const ask = normalizeAgentHookPayload(agentId, 't', { session_id: 's', sessionID: 's', ...payload })?.ask
    return ask && 'always' in ask ? ask.always : undefined
  }
  const claude = (...suggestions: object[]) => always('claude-code', { hook_event_name: 'Ask', ask_id: 'c', tool_name: 'Bash', tool_input: { command: 'make' }, suggestions })

  it('is what Claude suggests, all of it', () => {
    const rule = { type: 'addRules', behavior: 'allow', destination: 'localSettings', rules: [{ toolName: 'Bash', ruleContent: 'make:*' }] }
    expect(claude(rule)).toMatch(/^Commands that start with make, /)
    expect(claude({ type: 'setMode', mode: 'acceptEdits', destination: 'session' })).toBe('Edits to files, until this session ends')
    // What Cate cannot say is not offered.
    expect(claude(rule, { type: 'somethingNew', destination: 'session' })).toBeUndefined()
    expect(claude({ ...rule, behavior: 'deny' })).toBeUndefined()
    expect(claude({ ...rule, destination: 'elsewhere' })).toBeUndefined()
    expect(claude()).toBeUndefined()
  })

  it('is what Codex would do', () => {
    const codex = (extra: object) => always('codex', { hook_event_name: 'Ask', ask_id: 'c', tool_name: 'Bash', tool_input: { command: 'make all' }, ...extra })
    expect(codex({ rule: ['make'] })).toBe('Commands that start with make, in every project')
    expect(codex({ for_session: true })).toBe('This command, until this session ends')
    expect(codex({})).toBeUndefined()
  })
})
