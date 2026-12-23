import { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { expect, it, vi } from 'vitest'
import { createLogger } from '@kernel/log/contract'
import { MAIN_WINDOW, type PanelRecord } from '@workspace/document/contract'
import { createDocumentService } from '@workspace/document/runtime'
import type { AgentChangeRecord } from '@services/agents/contract'
import { ReviewSession, type ReviewSessionDeps } from './session'

it('gives the files it lists as context, each once, under its source filters', async () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'review-flow-'))
  const document = createDocumentService({ file: path.join(dir, 'document.json'), debounceMs: 60_000 })
  const record: PanelRecord = { id: 'review', type: 'review', title: 'Review', fields: { repoPath: '/repo' } }
  document.apply({ kind: 'addPanel', record, at: { to: 'window', windowId: MAIN_WINDOW } })
  const change = (id: string, agentId: AgentChangeRecord['agentId'], paths: string[]): AgentChangeRecord => ({
    id, agentId, sessionId: id, turnId: 't', panelIds: [], cwd: '/repo', createdAt: id,
    files: paths.map((file) => ({ path: file, uncommitted: true, hunks: [], additions: 1, deletions: 0, coverage: 'patch' as const })),
  })
  let records: AgentChangeRecord[] = []
  const deps = {
    root: '/repo',
    repository: { watchStatus: () => () => {}, refreshStatus: () => {} },
    agents: {
      cachedChanges: () => undefined,
      readChanges: async () => ({ revision: String(records.length), records }),
      onChanges: () => () => {},
      readiness: async () => [],
    },
  } as unknown as ReviewSessionDeps
  const session = new ReviewSession({
    panelId: 'review', document, log: createLogger('test'), surface: async () => undefined,
    store: { read: () => undefined, write: () => {}, flush: async () => {} },
  }, record, deps)
  const op = (value: Parameters<ReviewSession['handleOp']>[0]) => session.handleOp(value, { clientId: 'c', connectionId: 1 })
  try {
    await session.start()
    expect(await session.flowContent()).toBeNull()
    records = [change('1', 'codex', ['a.ts', 'b.ts']), change('2', 'claude-code', ['b.ts', 'c.ts'])]
    await op({ kind: 'refresh' })
    await vi.waitFor(async () => expect((await session.flowContent())?.text.split('\n').sort()).toEqual(['a.ts', 'b.ts', 'c.ts']))
    await op({ kind: 'updateFilter', patch: { sessionId: '1' } })
    expect(await session.flowContent()).toMatchObject({ shows: 'the changed files it lists', text: 'a.ts\nb.ts', keep: 'start' })
  } finally {
    session.dispose('shutdown')
    document.dispose()
    rmSync(dir, { recursive: true, force: true })
  }
})
