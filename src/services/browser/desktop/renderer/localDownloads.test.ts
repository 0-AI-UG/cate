import { expect, it, vi } from 'vitest'
import type { BrowserDownloadEntry, BrowserPageBridge } from '../../contract'
import { createLocalDownloads, type DownloadOwner } from './localDownloads'

const GUEST = 7
const entry = (state: BrowserDownloadEntry['state']): BrowserDownloadEntry => ({
  id: 'd1', url: 'https://example.com/report.pdf', filename: 'report.pdf', filePath: '/Users/me/Downloads/report.pdf',
  state, receivedBytes: 3, totalBytes: 3, at: 1,
})

function setup({ store = async () => ({ path: '/data/browser/downloads/report.pdf' }) }: { store?: DownloadOwner['storeDownload'] } = {}) {
  let report!: Parameters<BrowserPageBridge['onDownloads']>[0]
  const bytes = new Uint8Array([1, 2, 3])
  const bridge = {
    onDownloads: (listener: typeof report) => { report = listener; return () => {} },
    readDownload: vi.fn(async () => bytes),
    downloadAction: vi.fn(async () => ({ ok: true as const })),
  }
  const recordDownload = vi.fn(async (_args: { panelId: string; entry: BrowserDownloadEntry }) => {})
  const storeDownload = vi.fn(store)
  const downloads = createLocalDownloads(bridge as unknown as BrowserPageBridge)
  downloads.ownGuest(GUEST, { panelId: 'browser-1', browserData: { recordDownload } as unknown as DownloadOwner['browserData'], storeDownload })
  return {
    bridge, bytes, downloads, recordDownload, storeDownload,
    report: (state: BrowserDownloadEntry['state'], webContentsId = GUEST) => report({ webContentsId, downloads: [entry(state)] }),
    /** Where the workspace was last told the file is. */
    recorded: () => recordDownload.mock.lastCall?.[0],
  }
}

it('copies a finished download into the workspace once, and lists it there under that path', async () => {
  const t = setup()
  t.report('progressing')
  // This client's own path means nothing to the others.
  expect(t.recorded()).toEqual({ panelId: 'browser-1', entry: { ...entry('progressing'), filePath: '' } })
  expect(t.storeDownload).not.toHaveBeenCalled()

  t.report('completed')
  await vi.waitFor(() => expect(t.recorded()?.entry.filePath).toBe('/data/browser/downloads/report.pdf'))
  expect(t.storeDownload).toHaveBeenCalledWith('report.pdf', t.bytes)
  t.report('completed')
  expect(t.recorded()?.entry.filePath).toBe('/data/browser/downloads/report.pdf')
  expect(t.storeDownload).toHaveBeenCalledOnce()
})

it('lists a finished download without a path when its copy fails', async () => {
  const t = setup({ store: async () => { throw new Error('too large') } })
  t.report('completed')
  await vi.waitFor(() => expect(t.storeDownload.mock.settledResults[0]?.type).toBe('rejected'))
  expect(t.recorded()?.entry).toMatchObject({ state: 'completed', filePath: '' })
  expect(t.downloads.isLocal('d1')).toBe(true)
})

it('only the client that made a download can open, reveal or cancel it', async () => {
  const t = setup()
  await expect(t.downloads.act('d1', 'open')).resolves.toEqual({ error: 'download-not-found' })
  t.report('progressing')
  await expect(t.downloads.act('d1', 'cancel')).resolves.toEqual({ ok: true })
  expect(t.bridge.downloadAction).toHaveBeenCalledWith(GUEST, 'd1', 'cancel')
})
