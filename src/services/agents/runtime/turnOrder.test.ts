// Whatever a CLI's hooks say in a turn, lost, twice, or late: once the turn
// ended the agent is at its prompt, so what waits in the queue goes out, and
// nothing shows as running that does not. Many turns, each with its own seed;
// a failure names it.

import { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { agentCliPayloads } from '../../../test/agentCliPayloads'
import { AGENT_HOOK_SPECS, AGENTS, normalizeAgentHookPayload, type AgentStep } from '../contract'
import { createAgentStatusMachine } from './status'
import { createAgentStepLog } from './steps'

const TERMINAL = 'pty'
/** Each step reads the disk, which is slow on a busy Windows machine. */
const TURNS = 300

/** A small seeded generator (mulberry32). */
function random(seed: number) {
  const next = () => {
    seed = (seed + 0x6d2b79f5) | 0
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed)
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
  return { chance: (p: number) => next() < p, pick: <T>(list: readonly T[]): T => list[Math.floor(next() * list.length)] }
}

let dir: string
beforeEach(() => { dir = mkdtempSync(path.join(os.tmpdir(), 'cate-turn-order-')) })
afterEach(() => { rmSync(dir, { recursive: true, force: true }) })

describe.each(AGENTS.map(({ id }) => id))('a turn of %s', (agentId) => {
  const run = () => {
    const status = createAgentStatusMachine(() => {})
    const steps = new Map<string, AgentStep>()
    const log = createAgentStepLog((_terminal, step, subagentId) => { steps.set(`${subagentId ?? ''}/${step.id}/${step.at}`, step) })
    status.notePresence(TERMINAL, true, false, agentId)
    return {
      status,
      running: () => [...steps.values()].filter((step) => step.state === 'running'),
      /** As a post reaches them in the runtime (terminal.ts). */
      say(payloads: readonly object[]) {
        for (const payload of payloads as Array<Record<string, unknown>>) {
          for (const use of AGENT_HOOK_SPECS[agentId].toolUses(payload)) log.use(TERMINAL, use, dir)
          const event = normalizeAgentHookPayload(agentId, TERMINAL, payload)
          if (!event) continue
          status.noteHookEvent(event)
          if (event.subagent?.done) log.settleSubagent(TERMINAL, event.subagent.id)
          log.settle(TERMINAL, status.runningCalls(TERMINAL))
        }
      },
    }
  }

  it('is over once its end is said, whatever came before it, and stays over for what comes late', () => {
    for (let seed = 1; seed <= TURNS; seed++) {
      const { chance, pick } = random(seed)
      const cli = agentCliPayloads(agentId, dir)
      const { status, running, say } = run()
      for (const turn of ['t1', 't2', 't3']) {
        say(cli.start(turn))
        expect(status.canReceivePrompt(TERMINAL), `seed ${seed}: ${turn} started`).toBe(false)
        const late: object[] = []
        for (let act = 0; act < 6; act++) {
          const id = `${turn}-${act}`
          const said = pick([
            () => [...cli.tool(id), ...cli.toolDone(id, { output: 'x' })],
            () => [...cli.permit(), ...cli.allowed()],
            () => [...cli.ask(), ...cli.answer()],
            () => cli.tool(id),
          ])()
          for (const payload of said) {
            if (chance(0.15)) continue
            say([payload])
            if (chance(0.15)) say([payload])
          }
          // Its end is on its way when the turn's arrives.
          if (chance(0.3)) late.push(...cli.toolDone(id))
        }
        say(chance(0.3) ? cli.interrupt() : cli.end())
        const over = (when: string) => {
          expect(status.canReceivePrompt(TERMINAL), `seed ${seed}: ${turn} ${when}`).toBe(true)
          expect(status.status(TERMINAL), `seed ${seed}: ${turn} ${when}`).toBe('waitingForInput')
          expect(running().filter(({ background }) => !background), `seed ${seed}: ${turn} ${when}`).toEqual([])
        }
        over('ended')
        // Only a CLI that names its turns can say something late: the others
        // post from inside the agent, in order.
        if (agentId === 'claude-code' || agentId === 'codex') {
          say(late)
          over('ended, and more came late')
        }
      }
    }
  }, 30_000)
})
