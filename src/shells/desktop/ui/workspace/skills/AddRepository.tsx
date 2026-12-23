// "Add repository" in the skills menu: a field for its name or address. Enter
// looks into it, and a row says what it has and adds it. Those of Cate's that
// were removed come back here too, by name or all at once.

import { useRef, useState } from 'react'
import { ArrowLeft, Github, Plus, RotateCcw } from 'lucide-react'
import type { RuntimeProxy } from '@kernel/rpc/contract'
import { errorMessage } from '@kernel/interaction'
import { parseSkillRepo } from '@workspace/skills/contract'
import { MenuList, PaletteTextInput, Spinner, useEscapeLayer } from '../../kernel/interaction'

type NamedRepo = NonNullable<ReturnType<typeof parseSkillRepo>>

export function AddRepository({ skills, removed, onDone, onBack }: {
  skills: RuntimeProxy['skills']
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
  const look = () => {
    const named = parseSkillRepo(text)
    if (!named) { setError('Enter owner/repo or a GitHub address.'); return }
    void run(async () => {
      const preview = await skills.previewSource(named)
      const fresh = preview.skills.filter((skill) => !skill.inCatalog).length
      if (fresh) setFound({ named, repo: preview.repo, count: fresh })
      else setError(preview.skills.length ? `The catalog has ${preview.repo} already.` : `${preview.repo} has no skills.`)
    }, 'Could not read that repository.')
  }
  const pick = (id: string) => {
    if (id === 'back') onBack()
    if (id === 'add' && found) void run(async () => { await skills.addSource(found.named); onDone(found.repo) }, 'Could not add that repository.')
    if (id === 'restore') void run(async () => { await skills.restoreSources(); onDone() }, 'Could not restore the repositories.')
  }

  return (
    <MenuList
      role="listbox"
      label="Add repository"
      // The field has the focus: there is nothing to pick before it is filled in.
      autoFocus={false}
      typeInto={inputRef}
      className="px-1 pb-1"
      entries={[
        ...(found ? [{ id: 'add', label: `Add ${found.repo}`, icon: <Plus size={14} className="shrink-0 text-muted" />, accelerator: `${found.count} ${found.count === 1 ? 'skill' : 'skills'}` }] : []),
        ...(removed ? [{ id: 'restore', label: `Restore ${removed} removed`, icon: <RotateCcw size={14} className="shrink-0 text-muted" /> }] : []),
      ]}
      tail={[
        { type: 'separator' },
        { id: 'back', label: 'Back', icon: <ArrowLeft size={14} className="shrink-0 text-muted" />, accelerator: 'Esc' },
      ]}
      onPick={pick}
      header={(
        <div className="px-0.5 py-1.5">
          <PaletteTextInput
            ref={inputRef}
            autoFocus
            data-list-field=""
            icon={busy ? <Spinner size={14} label="Working" /> : <Github size={14} />}
            value={text}
            spellCheck={false}
            onChange={(e) => { setText(e.target.value); setFound(null); setError(null) }}
            // Until it is looked into, Enter looks; then it picks the row.
            onKeyDown={(e) => { if (e.key === 'Enter' && !found) { e.preventDefault(); e.stopPropagation(); look() } }}
            placeholder="owner/repo or GitHub address"
            aria-label="Repository"
          />
          {error ? <div role="alert" className="px-1 pt-1.5 text-[11px] text-danger">{error}</div>
            : !found && <p className="px-1 pt-1.5 text-[11px] text-muted">Press Enter to look it up</p>}
        </div>
      )}
    />
  )
}
