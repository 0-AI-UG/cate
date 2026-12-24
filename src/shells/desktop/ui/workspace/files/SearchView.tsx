// =============================================================================
// SearchView — dedicated activity-bar view for project-wide content search,
// modelled on VS Code's Search view. Streams ripgrep results into searchStore.
// =============================================================================

import React, { useEffect, useMemo, useRef, useState } from 'react'
import { Search as MagnifyingGlass, SlidersHorizontal, Eraser } from 'lucide-react'
import { SearchResultsTree } from './SearchResultsTree'
import { Spinner, Tooltip, IconButton, TextInput, PaletteTextInput, Toggle } from '../../kernel/interaction'
import { useGitTree } from './gitTree'
import { type SearchStore, lineKey } from './searchStore'
import { SearchStoreContext, useSearchStoreContext as useSearchStore } from './SearchStoreContext'

interface ToggleBtnProps {
  active: boolean
  onClick: () => void
  label: string
  children: React.ReactNode
}
const ToggleBtn: React.FC<ToggleBtnProps> = ({ active, onClick, label, children }) => (
  <Tooltip label={label}>
    <button
      type="button"
      aria-label={label}
      aria-pressed={active}
      onClick={onClick}
      className={`flex items-center justify-center w-5 h-5 rounded-lg text-[11px] leading-none transition-colors ${
        active ? 'bg-accent text-white' : 'text-secondary hover:text-primary hover:bg-surface-5'
      }`}
    >
      {children}
    </button>
  </Tooltip>
)

export interface SearchViewProps {
  workspaceId: string
  rootPath: string
  scopeControl?: React.ReactNode
  focusInput?: boolean
  onOpenMatch?: (path: string, line: number, column: number) => void
  store: SearchStore
  focusToken?: number
}

export function SearchView(props: SearchViewProps) {
  const store = props.store
  return <SearchStoreContext.Provider value={store}>
    <SearchContent {...props} />
  </SearchStoreContext.Provider>
}

function SearchContent({ workspaceId, rootPath, scopeControl, onOpenMatch, focusInput = true, focusToken: requestedFocus }: SearchViewProps) {
  const query = useSearchStore((s) => s.query)
  const isRegex = useSearchStore((s) => s.isRegex)
  const matchCase = useSearchStore((s) => s.matchCase)
  const wholeWord = useSearchStore((s) => s.wholeWord)
  const includes = useSearchStore((s) => s.includes)
  const excludes = useSearchStore((s) => s.excludes)
  const respectIgnore = useSearchStore((s) => s.respectIgnore)
  const optionsExpanded = useSearchStore((s) => s.optionsExpanded)

  const status = useSearchStore((s) => s.status)
  const files = useSearchStore((s) => s.files)
  const truncated = useSearchStore((s) => s.truncated)
  const error = useSearchStore((s) => s.error)
  const dismissedFiles = useSearchStore((s) => s.dismissedFiles)
  const dismissedLines = useSearchStore((s) => s.dismissedLines)

  const setQuery = useSearchStore((s) => s.setQuery)
  const setOptions = useSearchStore((s) => s.setOptions)
  const toggleOptionsExpanded = useSearchStore((s) => s.toggleOptionsExpanded)

  const inputRef = useRef<HTMLInputElement>(null)
  // Placeholders show only while a field is focused (hidden at rest).
  const [focusedField, setFocusedField] = useState<'query' | 'include' | 'exclude' | null>(null)
  // Git decorations so result file rows tint like the Explorer.
  const gitTree = useGitTree(workspaceId, rootPath)

  // Focus the input when something requests it (e.g. Cmd+Shift+F).
  useEffect(() => {
    if (!focusInput) return
    inputRef.current?.focus()
    inputRef.current?.select()
  }, [requestedFocus, focusInput])

  // Visible files + accurate counts (excluding dismissed files / lines).
  const { visibleFiles, matchCount, fileCount } = useMemo(() => {
    const vf = files.filter((f) => !dismissedFiles.has(f.path))
    let matches = 0
    let fileCnt = 0
    for (const f of vf) {
      let fileMatches = 0
      for (const ln of f.lines) {
        if (dismissedLines.has(lineKey(f.path, ln.line))) continue
        fileMatches += ln.ranges.length
      }
      if (fileMatches > 0) {
        matches += fileMatches
        fileCnt += 1
      }
    }
    return { visibleFiles: vf, matchCount: matches, fileCount: fileCnt }
  }, [files, dismissedFiles, dismissedLines])

  const hasQuery = query.trim().length > 0

  // Reset the search: clear the query, results, and any in-flight run.
  const clearSearch = (): void => {
    setQuery('')
    inputRef.current?.focus()
  }

  return (
    <div className="flex flex-col h-full">
      {scopeControl && <div className="px-2 pt-1.5">{scopeControl}</div>}

      {/* Query input + match-mode toggles */}
      <div className="px-2 py-1.5 flex flex-col gap-1.5">
        <div className="flex items-center gap-1">
          <PaletteTextInput
            ref={inputRef}
            icon={<MagnifyingGlass size={13} />}
            containerClassName="min-w-0 flex-1 !pr-1"
            inputClassName="!text-xs"
            value={query}
            aria-label="Search"
            onChange={(e) => setQuery(e.target.value)}
            onFocus={() => setFocusedField('query')}
            onBlur={() => setFocusedField(null)}
            onKeyDown={(e) => {
              if (e.key === 'Escape') setQuery('')
              e.stopPropagation()
            }}
            placeholder={focusedField === 'query' ? 'Search' : ''}
            spellCheck={false}
            trailing={<div className="flex shrink-0 items-center gap-0.5">
              <ToggleBtn active={matchCase} onClick={() => setOptions({ matchCase: !matchCase })} label="Match Case">
                Aa
              </ToggleBtn>
              <ToggleBtn active={wholeWord} onClick={() => setOptions({ wholeWord: !wholeWord })} label="Match Whole Word">
                <span className="underline">ab</span>
              </ToggleBtn>
              <ToggleBtn active={isRegex} onClick={() => setOptions({ isRegex: !isRegex })} label="Use Regular Expression">
                .*
              </ToggleBtn>
            </div>}
          />
          {(hasQuery || files.length > 0) && <IconButton label="Clear search" size={24} onClick={clearSearch}><Eraser size={14} /></IconButton>}
          <IconButton
            label="Toggle search details"
            tooltip="Toggle Search Details"
            size={24}
            active={optionsExpanded}
            aria-expanded={optionsExpanded}
            onClick={toggleOptionsExpanded}
          >
            <SlidersHorizontal size={14} />
          </IconButton>
        </div>

        {optionsExpanded && (
          <div className="flex flex-col gap-1.5">
            <label className="block">
              <TextInput
                size="sm"
                layoutClassName="w-full px-2"
                value={includes}
                aria-label="files to include"
                onChange={(includes) => setOptions({ includes })}
                onKeyDown={(e) => e.stopPropagation()}
                onFocus={() => setFocusedField('include')}
                onBlur={() => setFocusedField(null)}
                placeholder={focusedField === 'include' ? 'src/**, *.ts' : 'Include'}
                spellCheck={false}
              />
            </label>
            <label className="block">
              <TextInput
                size="sm"
                layoutClassName="w-full px-2"
                value={excludes}
                aria-label="files to exclude"
                onChange={(excludes) => setOptions({ excludes })}
                onKeyDown={(e) => e.stopPropagation()}
                onFocus={() => setFocusedField('exclude')}
                onBlur={() => setFocusedField(null)}
                placeholder={focusedField === 'exclude' ? '*.lock, dist/**' : 'Exclude'}
                spellCheck={false}
              />
            </label>
            <div className="flex items-center justify-between text-[11px] text-secondary">
              Use ignore files
              <Toggle small label="Use ignore files" checked={respectIgnore} onChange={(on) => setOptions({ respectIgnore: on })} />
            </div>
          </div>
        )}
      </div>

      {/* Count / status line */}
      {hasQuery && (
        <div className="px-3 py-1 text-[11px] text-muted flex items-center gap-2 min-h-[22px]">
          {error ? (
            <span className="text-danger truncate" title={error}>{error}</span>
          ) : status === 'searching' && matchCount === 0 ? (
            <span className="flex items-center gap-1.5"><Spinner size={11} />Searching</span>
          ) : matchCount === 0 ? (
            <span>No results</span>
          ) : (
            <span>
              {matchCount} {matchCount === 1 ? 'result' : 'results'} in {fileCount}{' '}
              {fileCount === 1 ? 'file' : 'files'}
              {truncated && ' (truncated)'}
            </span>
          )}
        </div>
      )}

      {/* Results */}
      {hasQuery && !error && visibleFiles.length > 0 ? (
        <SearchResultsTree files={visibleFiles} git={gitTree} workspaceId={workspaceId} onOpenMatch={onOpenMatch} />
      ) : !hasQuery ? (
        <div className="flex-1 flex items-center justify-center text-xs text-muted px-4 text-center">
          Search across files in this folder.
        </div>
      ) : (
        <div className="flex-1" />
      )}
    </div>
  )
}
