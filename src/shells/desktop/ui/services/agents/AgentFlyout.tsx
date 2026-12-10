// A column of agent logos in a pill that springs open from the button it
// belongs to: the look of every "pick an agent CLI" menu.

import React, { useEffect, useRef } from 'react'
import { agentDisplayName, type AgentId } from '@services/agents/contract'
import { MenuList, POPOVER_SURFACE, Tooltip, useListNavigation } from '../../kernel/interaction'
import { AgentMark } from './AgentMark'

export interface AgentFlyoutExtra {
  label: string
  icon: React.ReactNode
  onPick(): void
}

const EXTRA = '\u0000extra'

export function AgentFlyout({ agents, side, label, itemLabel, disabled = false, autoFocus = false, onPick, children, extra }: {
  agents: readonly AgentId[]
  /** The side of the button it opens on; the column grows away from it. */
  side: 'up' | 'down' | 'left' | 'right'
  label: string
  itemLabel(name: string, agentId: AgentId): string
  disabled?: boolean
  /** Take focus when shown (a flyout opened by a click); one that opens on
   *  hover leaves focus where it is. */
  autoFocus?: boolean
  onPick(agentId: AgentId): void
  /** Shown in the pill in place of the logos (loading, nothing to pick). */
  children?: React.ReactNode
  /** A last row after the agents ("Set up agents"), picked like them. */
  extra?: AgentFlyoutExtra
}): React.ReactElement {
  const down = side === 'down'
  if (side === 'right') return <AgentRow agents={agents} label={label} itemLabel={itemLabel} disabled={disabled} autoFocus={autoFocus} onPick={onPick} extra={extra}>{children}</AgentRow>
  return (
    <div
      className={`cate-spawn-flyout min-w-[176px] p-1 ${POPOVER_SURFACE}`}
      style={{ transformOrigin: side === 'up' ? 'bottom center' : down ? 'top center' : 'bottom right' } as React.CSSProperties}
    >
      <MenuList
        label={label}
        autoFocus={autoFocus}
        rowsClassName="flex flex-col gap-0.5"
        entries={[
          ...(children !== undefined && children !== null ? [{ type: 'custom' as const, key: 'content', node: children }] : agents.map((agentId) => ({
            id: agentId,
            label: agentDisplayName(agentId),
            ariaLabel: itemLabel(agentDisplayName(agentId), agentId),
            icon: <AgentMark agent={agentId} size={16} />,
            enabled: !disabled,
          }))),
          ...(extra ? [{ type: 'separator' as const }, { id: EXTRA, label: extra.label, icon: extra.icon }] : []),
        ]}
        onPick={(id) => { if (id === EXTRA) extra?.onPick(); else onPick(id as AgentId) }}
      />
    </div>
  )
}

/** Inline: a row of slim logo buttons inside the toolbar pill that holds the
 *  button, with the list keys (←/→ for a row, Enter). */
function AgentRow({ agents, label, itemLabel, disabled, autoFocus, onPick, extra, children }: {
  agents: readonly AgentId[]
  label: string
  itemLabel(name: string, agentId: AgentId): string
  disabled: boolean
  autoFocus: boolean
  onPick(agentId: AgentId): void
  extra?: AgentFlyoutExtra
  children?: React.ReactNode
}): React.ReactElement {
  const ref = useRef<HTMLDivElement>(null)
  const hasContent = children !== undefined && children !== null
  const shown = hasContent ? [] : agents
  // Logo buttons have no room for digit chips: arrows and Enter only.
  const nav = useListNavigation({
    count: shown.length + (extra ? 1 : 0),
    orientation: 'horizontal',
    numbered: false,
    isEnabled: (index) => index === shown.length || !disabled,
    initial: autoFocus ? 0 : -1,
    onPick: (index) => { if (index === shown.length) extra?.onPick(); else onPick(shown[index]) },
  })
  const cell = (index: number) => `h-7 w-7 shrink-0 flex items-center justify-center rounded-md hover:bg-hover-strong active:scale-[0.94] transition-colors duration-100 disabled:opacity-30 disabled:grayscale disabled:pointer-events-none ${index === nav.active ? 'bg-hover-strong' : ''}`
  useEffect(() => { if (autoFocus) ref.current?.focus({ preventScroll: true }) }, [autoFocus])
  return (
    <div ref={ref} role="listbox" aria-label={label} aria-orientation="horizontal" tabIndex={-1} onKeyDown={nav.onKeyDown}
      className="cate-stagger flex items-center gap-px outline-none">
      {hasContent ? children : shown.map((agentId, index) => {
        const name = itemLabel(agentDisplayName(agentId), agentId)
        return (
          <Tooltip key={agentId} label={name} placement="top">
            <button
              type="button"
              {...nav.rowProps(index)}
              aria-label={name}
              style={{ WebkitTapHighlightColor: 'transparent' }}
              className={`${cell(index)} text-secondary`}
            >
              <AgentMark agent={agentId} size={16} />
            </button>
          </Tooltip>
        )
      })}
      {extra && (
        <Tooltip label={extra.label} placement="top">
          <button type="button" {...nav.rowProps(shown.length)} aria-label={extra.label} className={`${cell(shown.length)} text-muted hover:text-primary`}>
            {extra.icon}
          </button>
        </Tooltip>
      )}
    </div>
  )
}
