// "Add repository" in the skills menu, a field over a list as "New worktree"
// is: a name or address typed or pasted is a row that looks into it, then one
// that says what it has and adds it. Those of Cate's that were removed come
// back here too, by name or all at once.

import { useRef, useState } from 'react'
import { ArrowLeft, Github, Plus, RotateCcw, Search } from 'lucide-react'
import type { WorkspaceProxy } from '@kernel/rpc/contract'
import { errorMessage } from '@kernel/interaction'
import { parseSkillRepo } from '@workspace/skills/contract'
import { MenuList, PaletteTextInput, Spinner, useEscapeLayer } from '../../kernel/interaction'

type NamedRepo = NonNullable<ReturnType<typeof parseSkillRepo>>

export function AddRepository({ skills, removed, onDone, onBack }: {
  skills: WorkspaceProxy['skills']
  /** How many of Cate's repositories are out of the catalog. */
  removed: number
  /** The catalog changed: `repo` was added, or those removed are back. */
  onDone: (repo?: string) => void
  onBack: () => void
}): JSX.Element {
  const [text, setText] = useState('')
  const [found, setFound] = useState<{ named: NamedRepo; repo: string; count: number } | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const inputRef = useRef<HTMLInputElement>(null)
  useEscapeLayer(onBack)

  const run = async (work: () => Promise<void>, failure: string) => {
    if (busy) return
    setBusy(true)
    setError(null)
    try { await work() } catch (err) { setError(errorMessage(err, failure)) } finally { setBusy(false) }
  }
  const named = parseSkillRepo(text)
  const look = () => {
    if (!named) { setError('Enter owner/repo or a GitHub address.'); return }
    void run(async () => {
      const preview = await skills.previewSource(named)
      const fresh = preview.skills.filter((skill) => !skill.inCatalog).length
      if (fresh) {
        setFound({ named, repo: preview.repo, count: fresh })
        // Back to the list: its digits pick what was found.
        inputRef.current?.closest<HTMLElement>('[role=listbox]')?.focus({ preventScroll: true })
      }
      else setError(preview.skills.length ? `The catalog has ${preview.repo} already.` : `${preview.repo} has no skills.`)
    }, 'Could not read that repository.')
  }
  const pick = (id: string) => {
    if (id === 'back') onBack()
    if (id === 'look') look()
    if (id === 'add' && found) void run(async () => { await skills.addSource(found.named); onDone(found.repo) }, 'Could not add that repository.')
    if (id === 'restore') void run(async () => { await skills.restoreSources(); onDone() }, 'Could not restore the repositories.')
  }

  return (
    <MenuList
      role="listbox"
      label="Add repository"
      typeInto={inputRef}
      className="px-1 pb-1"
      entries={[
        ...(named && !found ? [{ id: 'look', label: `Look up ${named.repo}`, enabled: !busy, icon: <Search size={14} className="shrink-0 text-muted" /> }] : []),
        ...(found ? [{ id: 'add', enabled: !busy, label: `Add ${found.repo}`, icon: <Plus size={14} className="shrink-0 text-muted" />, accelerator: `${found.count} ${found.count === 1 ? 'skill' : 'skills'}` }] : []),
        ...(removed ? [{ id: 'restore', enabled: !busy, label: `Restore ${removed} removed`, icon: <RotateCcw size={14} className="shrink-0 text-muted" /> }] : []),
      ]}
      tail={[
        { type: 'separator' },
        { id: 'back', label: 'Back', icon: <ArrowLeft size={14} className="shrink-0 text-muted" />, accelerator: 'Esc' },
      ]}
      onPick={pick}
      empty={!error && <div className="px-2 py-1.5 text-[11px] text-muted">Type or paste a repository</div>}
      header={(
        <div className="px-0.5 py-1.5">
          <PaletteTextInput
            ref={inputRef}
            data-list-field=""
            icon={busy ? <Spinner size={14} label="Working" /> : <Github size={14} />}
            value={text}
            spellCheck={false}
            onChange={(e) => { setText(e.target.value); setFound(null); setError(null) }}
            // Until it is looked into, Enter looks, wherever the pointer rests; then it picks the row.
            onKeyDown={(e) => { if (e.key === 'Enter' && !e.nativeEvent.isComposing && text.trim() && !found) { e.preventDefault(); e.stopPropagation(); look() } }}
            placeholder="owner/repo or GitHub address"
            aria-label="Repository"
          />
          {error && <div role="alert" className="px-1 pt-1.5 text-[11px] text-danger">{error}</div>}
        </div>
      )}
    />
  )
}
