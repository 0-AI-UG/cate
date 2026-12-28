// What each installed CLI does with a prompt that is typed and entered while
// its agent works: its own queue. Cate holds prompts until the turn is over
// or interrupts it (prompts.ts, sendNow.itest.ts); these pin what it would get by typing them at once. Real CLIs
// against a fake provider (nativeQueueFixture.ts). Where the CLIs differ, the
// table says how, so an update that changes one fails here.
import { describe, expect, test } from 'vitest'
import type { AgentId } from '../../contract'
import type { MockHookReply } from './hookMockProvider'
import { selectHookSmokeAgents } from './hookSmoke.config'
import { START, waitingTool, withQueue, type QueueSession } from './nativeQueueFixture'

interface NativeQueue {
  /** Several prompts that wait: all in the next request, or one in each. */
  takes: 'all' | 'one'
  /** A prompt typed while the model writes: the CLI cuts the reply and goes
   *  on with the prompt, goes on after the reply within the turn, or ends the
   *  turn and takes it without saying that a turn started. */
  whileWriting: 'cuts the reply' | 'goes on' | 'ends the turn'
  /** The submit hook runs for a prompt taken into a turn, so its context
   *  (relations, attachments) reaches the model. */
  submitHook: boolean
  /** A prompt taken into a turn is in the conversation Cate reads. */
  inConversation: boolean
  /** A prompt that waits when the person interrupts: sent at once, put back
   *  in the input, or left in the conversation without an answer. */
  onInterrupt: 'sent' | 'back in the input' | 'unanswered'
  /** A prompt typed into a permission dialog: waits behind it, or is lost
   *  while its Enter allows the command. */
  atPermission: 'waits' | 'allows the command'
  /** `/compact` in a turn: runs after the turn, runs instead of the rest of
   *  the turn, is refused, or stops the turn at once. */
  compact: 'after the turn' | 'cuts the turn short' | 'refused' | 'stops the turn'
}

const NATIVE_QUEUE: Record<AgentId, NativeQueue> = {
  'claude-code': {
    takes: 'all', whileWriting: 'ends the turn', submitHook: true, inConversation: false,
    onInterrupt: 'sent', atPermission: 'waits', compact: 'after the turn',
  },
  codex: {
    takes: 'all', whileWriting: 'cuts the reply', submitHook: true, inConversation: true,
    onInterrupt: 'back in the input', atPermission: 'allows the command', compact: 'refused',
  },
  opencode: {
    takes: 'all', whileWriting: 'goes on', submitHook: true, inConversation: true,
    onInterrupt: 'unanswered', atPermission: 'allows the command', compact: 'cuts the turn short',
  },
  pi: {
    takes: 'one', whileWriting: 'goes on', submitHook: false, inConversation: true,
    onInterrupt: 'back in the input', atPermission: 'allows the command', compact: 'stops the turn',
  },
}

const answer = (index: number): MockHookReply => ({ type: 'text', text: `answer-${index}` })
const gate = () => {
  let open = (): void => {}
  const opened = new Promise<void>((resolve) => { open = resolve })
  return { open, opened }
}
const prompts = (session: QueueSession) => session.requests().map((request) => request.prompts)
const userMessages = async (session: QueueSession) => (await session.conversation()).filter(({ role }) => role === 'user').map(({ text }) => text.trim())
const asksPermission = (session: QueueSession) => /do you want to proceed|would you like to run|permission required|allow command/i.test(session.screen())

/** Types prompt `number` (from 1) and waits until the CLI shows it waiting.
 *  Two typed without that wait can end up as one prompt (OpenCode). */
async function queue(agentId: AgentId, session: QueueSession, number: number, text = `CATE_Q${number} please`): Promise<void> {
  const hooked = session.contexts.length
  await session.send(text)
  await session.until(`queued prompt ${number}`, () => {
    switch (agentId) {
      // It lists them like sent ones, but runs the submit hook on Enter.
      case 'claude-code': return session.contexts.length > hooked && /queued/i.test(session.screen())
      case 'codex': return session.screen().includes(`↳ CATE_Q${number}`)
      case 'opencode': return (session.screen().match(/QUEUED/g) ?? []).length >= number
      case 'pi': return session.screen().includes(`Steering: CATE_Q${number}`)
    }
  })
}

const agents = selectHookSmokeAgents(process.env.CATE_HOOK_SMOKE_AGENTS)

describe.skipIf(process.env.CATE_LIVE_AGENT_CLIS !== '1')('a prompt typed while the agent works', () => {
  describe.each(agents)('%s', (agentId) => {
    const native = NATIVE_QUEUE[agentId]
    const live = (name: string, run: () => Promise<void>) => test.concurrent(name, { timeout: 180_000 }, run)
    const commandFirst = (index: number) => index === 0 ? waitingTool(agentId, 1) : answer(index)
    const inCommand = (session: QueueSession, number = 1) => session.until(`ran command ${number}`, () => session.started(number))

    live('joins the running turn once the command is done, word for word', () => withQueue(agentId, { reply: commandFirst }, async (session) => {
      await inCommand(session)
      await queue(agentId, session, 1, 'CATE_Q1 ä "quoted" 日本\nsecond line')
      expect(prompts(session), 'nothing goes to the model before the command is done').toEqual([['CATE_START']])
      expect(session.canReceivePrompt(), 'the agent still works').toBe(false)
      await session.release(1)
      await session.settled()
      expect(prompts(session)).toEqual([['CATE_START'], ['CATE_Q1']])
      const { body } = session.requests()[1]
      expect(body).toContain('CATE_Q1 ä \\"quoted\\" 日本\\nsecond line')
      expect(body.indexOf('released 1'), 'after the result of the command').toBeLessThan(body.indexOf('CATE_Q1'))
      expect(session.story().filter((entry) => entry === 'turn-end'), 'one turn').toHaveLength(1)
      expect(await userMessages(session)).toEqual([START, ...(native.inConversation ? ['CATE_Q1 ä "quoted" 日本\nsecond line'] : [])])
    }))

    live(`with others that wait, goes in order and once, ${native.takes === 'all' ? 'all together' : 'one per request'}`, () => withQueue(agentId, { reply: commandFirst }, async (session) => {
      await inCommand(session)
      for (const number of [1, 2, 3]) await queue(agentId, session, number)
      await session.release(1)
      await session.settled()
      expect(prompts(session)).toEqual(native.takes === 'all'
        ? [['CATE_START'], ['CATE_Q1', 'CATE_Q2', 'CATE_Q3']]
        : [['CATE_START'], ['CATE_Q1'], ['CATE_Q2'], ['CATE_Q3']])
      expect(session.story().filter((entry) => entry === 'turn-end'), 'one turn').toHaveLength(1)
    }))

    live('goes in after the command that runs, not at the end of the turn', () => withQueue(agentId, {
      reply: (index) => index < 3 ? waitingTool(agentId, index + 1) : answer(index),
    }, async (session) => {
      await inCommand(session)
      await session.release(1)
      await inCommand(session, 2)
      await queue(agentId, session, 1)
      await session.release(2)
      await inCommand(session, 3)
      expect(prompts(session)).toEqual([['CATE_START'], [], ['CATE_Q1']])
      await session.release(3)
      await session.settled()
      expect(prompts(session)).toEqual([['CATE_START'], [], ['CATE_Q1'], []])
    }))

    live(native.submitHook ? 'runs the submit hook, whose context reaches the model' : 'does not run the submit hook, so no context goes with it', () => withQueue(agentId, { reply: commandFirst }, async (session) => {
      await inCommand(session)
      const before = session.contexts.length
      await queue(agentId, session, 1)
      await session.release(1)
      await session.settled()
      const added = session.contexts.slice(before)
      expect(added).toHaveLength(native.submitHook ? 1 : 0)
      for (const context of added) expect(session.requests()[1].body).toContain(context)
    }))

    live(`while the model writes, ${native.whileWriting}`, () => {
      const first = gate(), second = gate()
      return withQueue(agentId, {
        // Claude draws a reply line by line.
        reply: (index) => index === 0 ? { type: 'text', text: 'first-reply\n\nmore', hold: first.opened }
          : index === 1 ? { type: 'text', text: 'second-reply\n\nmore', hold: second.opened } : answer(index),
      }, async (session) => {
        await session.until('wrote', () => session.screen().includes('first-reply'))
        if (native.whileWriting === 'cuts the reply') await session.send('CATE_Q1 please')
        else {
          await queue(agentId, session, 1)
          expect(prompts(session), 'it waits for the reply').toEqual([['CATE_START']])
          first.open()
        }
        await session.until('took the prompt', () => session.requests().length === 2)
        expect(prompts(session)[1]).toEqual(['CATE_Q1'])
        await session.until('wrote again', () => session.screen().includes('second-reply'))
        const ended = session.story().filter((entry) => entry.startsWith('turn-end'))
        if (native.whileWriting === 'ends the turn') {
          // Its hooks say it is over while it answers the prompt.
          expect(session.story().slice(-2)).toEqual(['turn-end', 'model(Q1)'])
          expect(session.canReceivePrompt()).toBe(true)
        } else {
          expect(ended, 'the same turn').toEqual([])
          expect(session.canReceivePrompt()).toBe(false)
        }
        first.open()
        second.open()
        await session.settled()
        expect(await userMessages(session)).toEqual([START, 'CATE_Q1 please'])
        const replies = (await session.conversation()).filter(({ role }) => role === 'assistant').map(({ text }) => text).join('\n')
        expect(replies).toContain('second-reply')
        expect(replies.includes('first-reply'), 'a reply that was cut is not kept').toBe(native.whileWriting !== 'cuts the reply')
      })
    })

    live(`that still waits when the person interrupts is ${native.onInterrupt}`, () => withQueue(agentId, { reply: commandFirst }, async (session) => {
      await inCommand(session)
      await queue(agentId, session, 1)
      await session.interrupt()
      if (native.onInterrupt === 'sent') {
        await session.until('sent the prompt', () => session.requests().length === 2)
        expect(prompts(session)[1]).toEqual(['CATE_Q1'])
        await session.settled()
        return
      }
      await session.until('stopped', () => session.story().some((entry) => entry.startsWith('turn-end')))
      await session.settled()
      expect(prompts(session), 'not sent').toEqual([['CATE_START']])
      if (native.onInterrupt === 'back in the input') {
        expect(await userMessages(session)).toEqual([START])
        session.key('\r')
      } else {
        expect(await userMessages(session)).toEqual([START, 'CATE_Q1 please'])
        await session.send('CATE_Q2 please')
      }
      await session.until('went on', () => session.requests().length === 2)
      expect(prompts(session)[1]).toEqual(native.onInterrupt === 'back in the input' ? ['CATE_Q1'] : ['CATE_Q1', 'CATE_Q2'])
      await session.settled()
    }))

    live(`into a permission dialog ${native.atPermission}`, () => withQueue(agentId, {
      asks: true, reply: (index) => index === 0 ? waitingTool(agentId, 1, true) : answer(index),
    }, async (session) => {
      await session.until('asked', () => asksPermission(session))
      expect(session.started(1)).toBe(false)
      if (native.atPermission === 'waits') {
        await queue(agentId, session, 1)
        expect(asksPermission(session), 'the dialog stays').toBe(true)
        expect(session.started(1)).toBe(false)
        // It ignores an Enter right after typing.
        let pressed = 0
        await session.until('allowed the command', () => {
          if (!session.started(1) && Date.now() - pressed > 1000) { session.key('\r'); pressed = Date.now() }
          return session.started(1)
        })
      } else {
        await session.send('CATE_Q1 please')
        await inCommand(session)
      }
      await session.release(1)
      await session.settled()
      expect(prompts(session)).toEqual([['CATE_START'], native.atPermission === 'waits' ? ['CATE_Q1'] : []])
    }))

    live('goes once the context is compacted, when typed meanwhile', () => {
      const summary = gate()
      return withQueue(agentId, { reply: answer, compaction: { type: 'text', text: 'summary', hold: summary.opened } }, async (session) => {
        await session.settled()
        await session.send('/compact')
        await session.until('compacted', () => session.log.some(({ at }) => at === 'compaction'))
        expect(session.canReceivePrompt()).toBe(false)
        await session.send('CATE_Q1 please')
        await session.until('queued the prompt', () => /queued|submitted at end/i.test(session.screen()))
        expect(prompts(session)).toEqual([['CATE_START']])
        summary.open()
        await session.until('took the prompt', () => session.requests().length === 2)
        expect(session.requests()[1].prompts).toContain('CATE_Q1')
        await session.settled()
      })
    })

    live(`as /compact: ${native.compact}`, () => withQueue(agentId, { reply: commandFirst, compaction: { type: 'text', text: 'summary' } }, async (session) => {
      const compactions = () => session.log.filter(({ at }) => at === 'compaction')
      await inCommand(session)
      await session.send('/compact')
      switch (native.compact) {
        case 'after the turn':
          await session.release(1)
          await session.until('compacted', () => compactions().length > 0)
          expect(session.story().slice(0, 4)).toEqual(['turn-start', 'model(START)', 'model()', 'turn-end'])
          break
        case 'cuts the turn short':
          await session.until('queued it', () => /compaction/i.test(session.screen()))
          expect(compactions()).toHaveLength(0)
          await session.release(1)
          await session.until('compacted', () => compactions().length > 0)
          expect(prompts(session), 'the model never answers the command').toEqual([['CATE_START']])
          break
        case 'refused':
          await session.until('refused it', () => /disabled while a task is in progress/i.test(session.screen()))
          await session.release(1)
          await session.settled()
          expect(compactions()).toHaveLength(0)
          expect(prompts(session)).toEqual([['CATE_START'], []])
          break
        case 'stops the turn':
          // The command was never released.
          await session.until('stopped', () => session.story().includes('turn-end interrupted'))
          expect(prompts(session)).toEqual([['CATE_START']])
      }
    }))
  })
})
