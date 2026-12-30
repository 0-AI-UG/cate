// What clients see of each installed agent CLI (the settled `agents.panels`
// stream every shell builds its threads and titles from) and the attention
// notifications, as the runtime produces them: the real CLI in a PTY against
// the fake provider, the production agents core and terminal agents with
// their hook server, and presence from real process scans as the terminal
// service runs them. Pins that every CLI is ready once open, before any hook
// (Needs attention), goes to work at once on a prompt, and is ready again
// once its turn ended: no wait flickers before its turn, and the turn's end
// notifies once, after the settle time.
import { mkdir, mkdtemp, realpath, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { describe, expect, test } from 'vitest'
import { activityForPid, snapshotProcessTree, type ActivityScan, type EnvContributor } from '@services/terminal/runtime'
import type { PanelRecord } from '@workspace/document/contract'
import type { NotificationEvent } from '@workspace/notifications/contract'
import { AGENT_DEFS, AGENT_LAUNCH, agentPhase, type AgentHookEvent, type AgentPhase } from '../../contract'
import { createAgentsCore } from '../core'
import { AGENT_WAIT_SETTLE_MS } from '../settle'
import { createTerminalAgents, type AgentTerminalService } from '../terminal'
import { typePrompt } from '../promptInput'
import { runLiveCli, runLiveTui } from '../changes/liveHarness'
import { cleanHookEnv, configureHookCli } from './hookCliFixture'
import { createHookMockProvider } from './hookMockProvider'
import { redactHookSmokeOutput, selectHookSmokeAgents } from './hookSmoke.config'

const selected = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)
const PANEL = 'term'
const TERMINAL = 'pty-threads'
/** The terminal service scans activity once a second. */
const SCAN_MS = 1_000
/** After the last expected change, how long nothing else may show. */
const QUIET_MS = 3_000
/** Opened: when the person types, after the TUI drew (some take seconds to
 *  boot, and their output never goes quiet: spinners, cursors). */
const TYPE_AFTER_MS = 10_000
/** A prompt typed while a TUI still boots is lost: the person types again. */
const RETYPE_AFTER_MS = 15_000

/** Consecutive repeats dropped: the phases a client went through. */
const steps = (phases: readonly (AgentPhase | null)[]): (AgentPhase | null)[] =>
  phases.filter((phase, index) => index === 0 || phase !== phases[index - 1])

const CASES = [
  { name: 'opened, then prompted', launchPrompt: null },
  { name: 'launched with a prompt', launchPrompt: 'CATE_THREADS reply briefly' },
] as const

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('installed agent as clients see it in threads', () => {
  for (const agentId of selected) {
    for (const scenario of CASES) {
      test(`${agentId}: ${scenario.name}`, { timeout: 150_000 }, async () => {
        const directory = await realpath(await mkdtemp(path.join(process.platform === 'darwin' ? '/tmp' : tmpdir(), `cate-threads-${agentId}-`)))
        const cwd = path.join(directory, 'repo')
        const config = { [agentId]: 'on' as const }
        const panels: PanelRecord[] = [{ id: PANEL, type: 'terminal', title: 'Terminal', fields: {} }]
        const notifications: Array<{ at: number; event: NotificationEvent }> = []
        const shown: Array<{ at: number; phase: AgentPhase | null }> = []
        const raw: Array<{ at: number; phase: AgentPhase | null }> = []
        const hookEvents: Array<{ at: number; event: AgentHookEvent }> = []

        // The terminal service's extension points, over the live PTY.
        const contributors = new Set<EnvContributor>()
        const inputs = new Set<(id: string, data: string) => void>()
        const outputs = new Set<(id: string, data: string) => void>()
        const exits = new Set<(id: string, code: number) => void>()
        const activity = new Set<(scan: ActivityScan) => void>()
        const add = <T>(set: Set<T>, value: T) => { set.add(value); return () => { set.delete(value) } }
        let pty: { write(data: string): void; pid: number } | null = null
        let screen = ''
        let cursorShown = true
        let takesPastes = false
        const service: AgentTerminalService = {
          registerEnvContributor: (contributor) => add(contributors, contributor),
          registerLaunchIntent: () => () => {},
          onInput: (observer) => add(inputs, observer),
          onOutput: (observer) => add(outputs, observer),
          onExit: (observer) => add(exits, observer),
          onActivity: (observer) => add(activity, observer),
          onProgramStatus: () => () => {},
          write: (id, data) => {
            pty?.write(data)
            for (const observer of inputs) observer(id, data)
          },
          cwd: async () => cwd,
          read: async () => ({ alt: false, text: screen }),
          statuses: () => ({}),
        }

        const agents = createAgentsCore({
          root: cwd,
          agentsDir: path.join(directory, 'agents'),
          trust: { isTrusted: () => true, requireTrusted: () => {} },
          settings: { agentHookInjection: () => config },
          panelContent: async () => null, skills: { automatic: () => [], mark: () => '', reference: async () => ({ description: '', path: null }) }, relationRole: () => undefined,
          readableFile: async (file) => typeof file === 'string' ? file : file.name,
          hostsAgent: (type) => type === 'terminal',
          document: {
            panel: (id) => panels.find((panel) => panel.id === id),
            panels: () => panels,
            relations: () => [], note: () => null, skill: () => null,
            worktreePath: () => undefined,
            setRelationContextMode: () => {},
            setTitleFromAgent: () => {},
            onChange: () => () => {},
          },
          resolveCheckout: async (dir) => dir ?? cwd,
          snapshot: snapshotProcessTree,
          notify: (event) => { notifications.push({ at: Date.now(), event }) },
          homeDir: path.join(directory, 'home'),
        }, (base) => createTerminalAgents(base, service, { stampsFile: path.join(directory, 'agents', 'stamps.json'), env: cleanHookEnv }))
        const offShown = agents.shownPanels.subscribe((change) => {
          if (PANEL in change) shown.push({ at: Date.now(), phase: agentPhase(change[PANEL] ?? undefined) })
        })
        const offRaw = agents.panels.subscribe((change) => {
          if (PANEL in change) raw.push({ at: Date.now(), phase: agentPhase(change[PANEL] ?? undefined) })
        })
        const offHooks = agents.hooks.subscribe((event) => { hookEvents.push({ at: Date.now(), event }) })

        const provider = await createHookMockProvider()
        let scans: ReturnType<typeof setInterval> | null = null
        let terminalEnv: Record<string, string> = {}
        const trace = () => JSON.stringify({
          shown: shown.map(({ at, phase }) => [at % 100_000, phase]),
          raw: raw.map(({ at, phase }) => [at % 100_000, phase]),
          hooks: hookEvents.map(({ at, event }) => [at % 100_000, event.kind]),
          notifications: notifications.map(({ at, event }) => [at % 100_000, event.kind]),
          screen: screen.split('\n').filter((line) => line.trim()).slice(-10),
        }, null, 1)
        try {
          await mkdir(cwd, { recursive: true })
          await mkdir(path.join(directory, 'home'))
          await runLiveCli('git', ['init', '-q'], { cwd, env: cleanHookEnv() })
          // The CLI's fixture config reads the hook files Cate writes.
          await agents.hooks.prepareWorkspace(cwd, config, undefined, agentId)
          const env = cleanHookEnv()
          const launch = await configureHookCli(agentId, directory, cwd, env, provider, null)
          // Started as Cate starts an agent: the launch command in place of
          // the shell, the env every contributor gives it.
          terminalEnv = { ...env }
          for (const contribute of contributors) {
            const extra = await contribute({
              terminalId: TERMINAL, panelId: PANEL, cwd, env: terminalEnv,
              launch: { kind: AGENT_LAUNCH.start, params: { agentId } },
              executable: AGENT_DEFS[agentId].command, args: launch.args,
            })
            if (extra) terminalEnv = { ...terminalEnv, ...extra }
          }

          const phase = () => shown.at(-1)?.phase ?? null
          let typedAt = scenario.launchPrompt ? 0 : -1
          let typing: Promise<void> | null = null
          let tries = 0
          let lastTypedAt = 0
          let spawnedAt = 0
          let doneAt = 0
          await runLiveTui(AGENT_DEFS[agentId].command, launch.args, {
            cwd, env: terminalEnv, renderScreen: true, timeout: 120_000,
            onSpawn: (terminal) => {
              pty = terminal
              spawnedAt = Date.now()
              // As `agents.start` does: the first prompt goes through the prompts.
              if (scenario.launchPrompt) agents.send(PANEL, scenario.launchPrompt)
              let scanning = false
              scans = setInterval(() => {
                if (scanning) return
                scanning = true
                void snapshotProcessTree().then((tree) => {
                  const scan = { terminalId: TERMINAL, panelId: PANEL, pid: terminal.pid, activity: activityForPid(terminal.pid, tree), readsInput: cursorShown && takesPastes, tree }
                  for (const observer of activity) observer(scan)
                }).finally(() => { scanning = false })
              }, SCAN_MS)
            },
            onData: (chunk) => {
              const [shows, hides] = [chunk.lastIndexOf('\x1b[?25h'), chunk.lastIndexOf('\x1b[?25l')]
              if (shows !== hides) cursorShown = shows > hides
              if (chunk.includes('\x1b[?2004h')) takesPastes = true
              for (const observer of outputs) observer(TERMINAL, chunk)
            },
            respond: () => {
              // Opened: it shows ready, and once its TUI has drawn the person
              // types a prompt, again while no turn started.
              if (scenario.launchPrompt || phase() !== 'attention' || Date.now() - spawnedAt < TYPE_AFTER_MS) return undefined
              if (typedAt !== -1 && (tries >= 3 || Date.now() - lastTypedAt < RETYPE_AFTER_MS
                || hookEvents.some(({ at, event }) => at >= typedAt && event.kind === 'turn-start'))) return undefined
              if (typedAt === -1) typedAt = Date.now()
              lastTypedAt = Date.now()
              tries++
              typing = typePrompt({
                write: (data) => service.write(TERMINAL, data),
                onOutput: (listener) => add(outputs, () => listener()),
              }, 'CATE_THREADS reply briefly', true)
              return undefined
            },
            complete: (rendered) => {
              screen = rendered
              if (typedAt === -1) return false
              const ended = hookEvents.some(({ at, event }) => at >= typedAt && event.kind === 'turn-end')
              if (!ended || phase() !== 'attention' || notifications.length === 0) return false
              // Nothing else may show after the turn's end.
              if (!doneAt) doneAt = Date.now()
              return Date.now() - doneAt >= QUIET_MS
            },
          })
          await typing

          // Opened: ready (Needs attention) before any prompt, then at work,
          // then ready again. Launched with a prompt: at work from the start,
          // never ready before its turn. Nothing in between either way.
          const phases = steps(shown.map(({ phase }) => phase))
          expect(phases, trace()).toEqual(scenario.launchPrompt ? ['running', 'attention'] : ['attention', 'running', 'attention'])
          expect(shown.filter(({ at }) => at < typedAt).every(({ phase }) => phase === 'attention'), trace()).toBe(true)
          expect(notifications.map(({ event }) => event.kind), trace()).toEqual(['agent.needsInput'])
          const turnEnd = hookEvents.findLast(({ event }) => event.kind === 'turn-end')!.at
          expect(notifications[0].at - turnEnd, trace()).toBeGreaterThanOrEqual(AGENT_WAIT_SETTLE_MS - 50)
        } catch (error) {
          throw new Error(redactHookSmokeOutput(`${String(error)}\n${trace()}`, terminalEnv))
        } finally {
          if (scans) clearInterval(scans)
          offShown(); offRaw(); offHooks()
          agents.dispose()
          await provider.close()
          await rm(directory, { recursive: true, force: true }).catch(() => {})
        }
      })
    }
  }
})
