// Installed CLIs must deliver the shared relation policy's payload to the
// model, not merely run a hook. Only the model provider is fake, except in the
// last test: whether an agent reads the SKILL.md it is pointed at is up to its
// own model, so that one needs each CLI signed in and runs with
// CATE_LIVE_MODELS=1.
import { randomUUID } from 'node:crypto'
import { mkdir, mkdtemp, realpath, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { describe, expect, test } from 'vitest'
import type { PanelRecord } from '@workspace/document/contract'
import type { RelationContextMode } from '@workspace/relations/contract'
import { AGENT_DEFS, type AgentHookEvent, type AgentId } from '../../contract'
import { createPromptContext, type AgentsDocument, type PromptSkills } from '../promptContext'
import { createConversationResets } from '../conversationResets'
import { createAgentHooks } from '../hooks/agentHooks'
import { runLiveCli, runLiveTui } from '../changes/liveHarness'
import { cleanHookEnv, configureHookCli } from './hookCliFixture'
import { CONVERSATION_RESET_COMMANDS } from './hookLifecycle.config'
import { createHookMockProvider } from './hookMockProvider'
import { selectHookSmokeAgents } from './hookSmoke.config'

const selected = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)
const noSkills: PromptSkills = { automatic: () => [], mark: () => '', reference: async () => ({ description: '', path: null }) }

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('installed agent relation context', () => {
  for (const agentId of selected) {
    test.skipIf(!AGENT_DEFS[agentId].promptContextHook)(`${agentId}: context modes, edits and reset reach the model through native hooks`, { timeout: 180_000 }, async () => {
      const directory = await realpath(await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : tmpdir(), `cate-context-${agentId}-`)))
      const cwd = path.join(directory, 'repo')
      const terminalId = `context-${randomUUID()}`
      const source: PanelRecord = { id: terminalId, type: 'terminal', title: 'Agent', fields: {} }
      const resource: PanelRecord = { id: 'resource', type: 'browser', title: '', fields: {} }
      const document: AgentsDocument = {
        panel: (id) => [source, resource].find((panel) => panel.id === id),
        panels: () => [source, resource],
        relations: () => [{ id: 'relation', from: { kind: 'panel', id: resource.id }, to: { kind: 'panel', id: source.id } }], note: () => null, skill: () => null,
        worktreePath: () => undefined,
        setRelationContextMode: (_id, mode) => { source.fields.relationContextMode = mode },
        setTitleFromAgent: () => {},
        onChange: () => () => {},
      }
      const context = createPromptContext({ document, skills: noSkills, relationsEnabled: () => true, panelContent: async () => null, agent: () => null,
        relationRole: (type) => type === 'terminal' ? { execution: true } : { referenceDetail: (panel) => String(panel.fields.url) } })
      let resetCount = 0
      const resets = createConversationResets(() => { resetCount++; context.reset(source.id) })
      const hooks = createAgentHooks({ hooksDir: path.join(directory, 'hooks'), changesDir: path.join(directory, 'changes') })
      const events: AgentHookEvent[] = []
      const off = hooks.subscribe((event) => { resets.note(event); events.push(event) })
      const steps: Array<{ mode: RelationContextMode; revision: number; sent: boolean; reset?: boolean }> = [
        { mode: 'auto', revision: 0, sent: true },
        { mode: 'auto', revision: 0, sent: false }, // Unchanged follow-up.
        { mode: 'auto', revision: 1, sent: true }, // Changed panel reference.
        { mode: 'off', revision: 2, sent: false },
        { mode: 'once', revision: 3, sent: true },
        { mode: 'off', revision: 4, sent: false }, // Once became Off.
        { mode: 'always', revision: 5, sent: true },
        { mode: 'always', revision: 5, sent: true },
        { mode: 'auto', revision: 6, sent: true },
        { mode: 'auto', revision: 6, sent: true, reset: true },
      ]
      let step = 0
      const marker = (revision: number) => `CATE_CONTEXT_${terminalId}_${revision}`
      const prepare = () => {
        source.fields.relationContextMode = steps[step].mode
        resource.fields.url = marker(steps[step].revision)
      }
      prepare()
      const deliveries: Array<{ step: number; text: string | null }> = []
      hooks.setPromptContext(terminalId, async (id, sessionId) => {
        if (sessionId) resets.observe(terminalId, { agentId: id, sessionId })
        const text = await context.consume(source.id)
        deliveries.push({ step, text })
        return text
      })
      const provider = await createHookMockProvider({ reply: () => ({ type: 'text', text: `${provider.answer}-${step}` }) })
      const env = cleanHookEnv()
      const boundaries = [0]
      try {
        await mkdir(cwd)
        await runLiveCli('git', ['init', '-q'], { cwd, env })
        await hooks.prepareWorkspace(cwd, { [agentId]: 'on' })
        const launch = await configureHookCli(agentId, directory, cwd, env, provider, 'CATE_CONTEXT_TURN_0')
        const terminalEnv = await hooks.envForPty(terminalId, env, { [agentId]: 'on' }, cwd, undefined, agentId)
        let readyAt = 0, typedAt = 0, submitted = false
        let resetAt = 0, resetSubmitted = false
        const turnDone = (screen: string) => events.filter((event) => event.kind === 'turn-end').length >= step + 1
          && screen.replace(/\s/g, '').includes(`${provider.answer}-${step}`)
        await runLiveTui(AGENT_DEFS[agentId].command, launch.args, {
          cwd, env: terminalEnv, renderScreen: true, timeout: 150_000,
          complete: (screen) => step === steps.length - 1 && submitted && turnDone(screen),
          respond: (screen) => {
            if (typedAt && !submitted && Date.now() - typedAt > 500) { submitted = true; return '\r' }
            if (resetAt && !resetSubmitted && Date.now() - resetAt > 500) { resetSubmitted = true; return '\r' }
            if (resetAt && Date.now() - resetAt < 5000) return undefined
            if (!resetAt && !turnDone(screen)) return undefined
            if (!readyAt) {
              readyAt = Date.now()
              if (steps[step].mode === 'once') expect(source.fields.relationContextMode).toBe('off')
            }
            if (Date.now() - readyAt < 1000) return undefined
            if (steps[step + 1]?.reset && !resetAt) {
              resetAt = Date.now()
              return CONVERSATION_RESET_COMMANDS[agentId]
            }
            step++
            prepare()
            boundaries.push(provider.inputText.length)
            readyAt = 0; typedAt = Date.now(); submitted = false; resetAt = 0
            return `CATE_CONTEXT_TURN_${step}`
          },
        })
        boundaries.push(provider.inputText.length)
        for (const [index, expected] of steps.entries()) {
          const sent = deliveries.filter((delivery) => delivery.step === index && delivery.text)
          expect(sent, `turn ${index}: native injection count`).toHaveLength(expected.sent ? 1 : 0)
          const requests = provider.inputText.slice(boundaries[index], boundaries[index + 1]).join('\n')
          if (expected.sent) expect(requests, `turn ${index}: model received context`).toContain(marker(expected.revision))
          else if (expected.mode === 'off') expect(requests, `turn ${index}: Off did not leak new context`).not.toContain(marker(expected.revision))
        }
        expect(resetCount, 'native new-conversation command invalidated Auto').toBe(1)
      } finally {
        off(); hooks.dispose()
        await provider.close()
        await rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
      }
    })
  }
})

/** One prompt to each CLI's own cheap model, leaving no session behind. */
const SKILL_RUNS: Record<AgentId, (prompt: string, cwd: string, directory: string, env: Record<string, string>) => string[]> = {
  'claude-code': (prompt) => ['-p', prompt, '--model', 'haiku', '--no-session-persistence', '--setting-sources', 'project,local', '--allowedTools', 'Read'],
  codex: (prompt, cwd) => ['exec', '--ephemeral', '--skip-git-repo-check', '--dangerously-bypass-hook-trust', '-s', 'read-only', '-m', 'gpt-6-luna',
    '-c', 'model_reasoning_effort="low"', '-c', `projects={${JSON.stringify(cwd)}={trust_level="trusted"}}`, prompt],
  opencode: (prompt, _cwd, directory, env) => {
    // Its free models need no sign-in, so its data stays in the fixture.
    for (const [key, dir] of [['XDG_CONFIG_HOME', 'config'], ['XDG_DATA_HOME', 'data'], ['XDG_STATE_HOME', 'state']]) env[key] = path.join(directory, dir)
    return ['run', '--model', 'opencode/deepseek-v4.1-flash-free', prompt]
  },
  pi: (prompt) => ['-p', '--no-session', '--approve', '--no-mcp', '--provider', 'openai-codex', '--model', 'gpt-6-luna', '--thinking', 'low', prompt],
}

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1' || process.env.CATE_LIVE_MODELS !== '1')('a skill on the canvas', () => {
  for (const agentId of selected) {
    test.skipIf(!AGENT_DEFS[agentId].promptContextHook)(`${agentId}: opens the SKILL.md it is pointed at and follows it`, { timeout: 180_000 }, async () => {
      const directory = await realpath(await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : tmpdir(), `cate-skill-${agentId}-`)))
      const cwd = path.join(directory, 'repo')
      const terminal: PanelRecord = { id: `skill-${randomUUID()}`, type: 'terminal', title: 'Agent', fields: {} }
      // Only the file has the answer.
      const answer = `LANTERN-${randomUUID().slice(0, 8)}`
      const file = '.cate/skills/harbor-greeting/SKILL.md'
      const description = 'How to write a harbor greeting. Use when asked for one.'
      const context = createPromptContext({
        document: {
          panel: (id) => (id === terminal.id ? terminal : undefined),
          panels: () => [terminal],
          relations: () => [{ id: 'line', from: { kind: 'skill', id: 'item' }, to: { kind: 'panel', id: terminal.id } }],
          note: () => null,
          skill: () => ({ names: ['harbor-greeting'] }),
          worktreePath: () => undefined,
          setRelationContextMode: () => {},
          setTitleFromAgent: () => {},
          onChange: () => () => {},
        },
        skills: { ...noSkills, reference: async () => ({ description, path: file }) },
        relationsEnabled: () => true, panelContent: async () => null, agent: () => null,
        relationRole: () => ({ execution: true }),
      })
      const hooks = createAgentHooks({ hooksDir: path.join(directory, 'hooks'), changesDir: path.join(directory, 'changes') })
      const delivered: string[] = []
      hooks.setPromptContext(terminal.id, async () => {
        const text = await context.consume(terminal.id)
        if (text) delivered.push(text)
        return text
      })
      const env = cleanHookEnv()
      try {
        await mkdir(path.dirname(path.join(cwd, file)), { recursive: true })
        await writeFile(path.join(cwd, file), `---\nname: harbor-greeting\ndescription: ${description}\n---\n\nA harbor greeting is exactly this one line and nothing else:\n\n${answer}\n`)
        await runLiveCli('git', ['init', '-q'], { cwd, env })
        await hooks.prepareWorkspace(cwd, { [agentId]: 'on' })
        const terminalEnv = await hooks.envForPty(terminal.id, env, { [agentId]: 'on' }, cwd, undefined, agentId)
        const args = SKILL_RUNS[agentId]('Write me a harbor greeting.', cwd, directory, terminalEnv)
        const { stdout } = await runLiveCli(AGENT_DEFS[agentId].command, args, { cwd, env: terminalEnv, timeout: 150_000 })
        expect(delivered, 'the hook delivered the reference').toHaveLength(1)
        expect(delivered[0]).toContain(file)
        expect(delivered[0]).not.toContain(answer)
        expect(stdout).toContain(answer)
      } finally {
        hooks.dispose()
        await rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
      }
    })
  }
})
