import { expect, it } from 'vitest'
import { parseProgramStatus } from './programStatus'

// As claude 2.1.358, codex 0.180.0 and pi 1.4.0 wrote them.
it.each([
  ['?', '?'],
  ['state=idle:app=claude-code', { state: 'idle', app: 'claude-code' }],
  ['state=blocked:app=pi:kind=permission:msg=QWxsb3cgY29tbWFuZD8=', { state: 'blocked', app: 'pi' }],
  ['state=working', { state: 'working' }],
  // A command Claude Code left running, not the agent.
  ['state=working:app=claude-code:id=b6653y5w3:title=V2FpdA==', null],
  ['state=clear:id=b6653y5w3', null],
  ['state=clear', null],
  ['state=dancing:app=codex', null],
  ['', null],
])('reads %s', (payload, expected) => { expect(parseProgramStatus(payload)).toEqual(expected) })
