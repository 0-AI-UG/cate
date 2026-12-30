import { describe, expect, test } from 'vitest'
import { readFile, stat } from 'node:fs/promises'
import path from 'node:path'
import { assertCapturedEdit, LIVE_AGENT_CHANGES, runLiveTui } from './liveHarness'
import { createMockChangeFixture, MOCK_EDIT_PROMPT } from './liveMock'

/** In its terminal, the only place Cate follows Codex, until its turn ended. */
const runCodex = (fixture: Awaited<ReturnType<typeof createMockChangeFixture>>): Promise<void> => runLiveTui('codex', fixture.args, {
  cwd: fixture.cwd, env: fixture.env, renderScreen: true, timeout: 60_000,
  complete: () => fixture.posts.some(({ body }) => (body as { payload?: { hook_event_name?: string } }).payload?.hook_event_name === 'TurnEnd'),
})

describe.skipIf(!LIVE_AGENT_CHANGES)('real CLI recorded changes', () => {
  test('Claude native Edit reaches shipped authenticated ingestion and durable history', { timeout: 150_000 }, async () => {
    const fixture = await createMockChangeFixture('claude-code', (cwd) => [
      { name: 'Read', arguments: { file_path: path.join(cwd, 'target.txt') } },
      { name: 'Edit', arguments: { file_path: path.join(cwd, 'target.txt'), old_string: 'before', new_string: 'after' } },
    ])
    try {
      await fixture.run('claude', ['-p', MOCK_EDIT_PROMPT, '--tools', 'Read,Edit', '--allowedTools', 'Read,Edit',
        '--permission-mode', 'acceptEdits', '--no-session-persistence', ...fixture.args.slice(0, -1)])
      await assertCapturedEdit(fixture, 'claude-code')
    } finally { await fixture.close() }
  })

  test('Codex apply_patch reaches shipped authenticated ingestion and durable history', { timeout: 150_000 }, async () => {
    const fixture = await createMockChangeFixture('codex', () => [
      { name: 'apply_patch', arguments: '*** Begin Patch\n*** Update File: target.txt\n@@\n-before\n+after\n*** End Patch' },
    ])
    try {
      await runCodex(fixture)
      await assertCapturedEdit(fixture, 'codex')
    } finally { await fixture.close() }
  })

  test('Codex real multi-file patch preserves Unicode edits, creation, deletion coverage and rename attribution', { timeout: 150_000 }, async () => {
    const patch = '*** Begin Patch\n*** Update File: nested/é.txt\n@@\n first\n-before\n+after\n last\n*** Add File: created.txt\n+created\n*** Delete File: obsolete.txt\n*** Update File: rename-before.txt\n*** Move to: rename-after.txt\n@@\n-old-name\n+new-name\n*** End Patch'
    const fixture = await createMockChangeFixture('codex', () => [{ name: 'apply_patch', arguments: patch }], MOCK_EDIT_PROMPT,
      { 'nested/é.txt': 'first\nbefore\nlast\n', 'obsolete.txt': 'deleted-before-image\n', 'rename-before.txt': 'old-name\n' })
    try {
      await runCodex(fixture)
      expect(await readFile(path.join(fixture.cwd, 'nested', 'é.txt'), 'utf8')).toBe('first\nafter\nlast\n')
      expect(await readFile(path.join(fixture.cwd, 'created.txt'), 'utf8')).toBe('created\n')
      expect(await readFile(path.join(fixture.cwd, 'rename-after.txt'), 'utf8')).toBe('new-name\n')
      expect(await readFile(path.join(fixture.cwd, 'target.txt'), 'utf8')).toBe('before\n')
      await expect(stat(path.join(fixture.cwd, 'obsolete.txt'))).rejects.toMatchObject({ code: 'ENOENT' })
      await expect(stat(path.join(fixture.cwd, 'rename-before.txt'))).rejects.toMatchObject({ code: 'ENOENT' })
      const records = await fixture.records()
      expect(records.length).toBeGreaterThan(0)
      expect(records.every((record) => record.agentId === 'codex' && record.panelId === fixture.panelId && record.terminalId === fixture.terminalId && record.cwd === fixture.cwd)).toBe(true)
      expect(new Set(records.map((record) => record.sessionId)).size).toBe(1)
      expect(new Set(records.map((record) => record.turnId)).size).toBe(1)
      const files = records.flatMap((record) => record.files)
      // The checkout is snapshotted, so a rename is a deletion and a creation,
      // each with its real before image.
      expect(files.map((file) => file.path).sort()).toEqual(['created.txt', 'nested/é.txt', 'obsolete.txt', 'rename-after.txt', 'rename-before.txt'])
      expect(files.every((file) => file.coverage === 'patch')).toBe(true)
      const changedLines = (name: string, kind: 'add' | 'delete') => files.find((file) => file.path === name)!.hunks.flatMap((hunk) => hunk.lines)
        .filter((line) => line.kind === kind).map((line) => line.text)
      expect(changedLines('nested/é.txt', 'delete')).toEqual(['before'])
      expect(changedLines('nested/é.txt', 'add')).toEqual(['after'])
      expect(changedLines('created.txt', 'add')).toEqual(['created'])
      expect(changedLines('created.txt', 'delete')).toEqual([])
      expect(changedLines('rename-before.txt', 'delete')).toEqual(['old-name'])
      expect(changedLines('rename-after.txt', 'add')).toEqual(['new-name'])
      expect(changedLines('obsolete.txt', 'delete')).toEqual(['deleted-before-image'])
      expect(await fixture.reopened()).toEqual(records)
    } finally { await fixture.close() }
  })
})
