import { useEffect, useMemo, useState, type MouseEventHandler, type ReactNode } from 'react'
import type { PanelRecord } from '@workspace/document/contract'
import { panelDefinition, panelRowLabel } from '@client/host'
import { isIconName } from '@kernel/interaction/contract'
import { Icon, ShimmerText } from '../../kernel/interaction'
import { usePanelWorktrees, useTheme, useWorktreeColor, worktreeColor } from '../../workspace/repository'
import { usePanelDecorations, type PanelDecoration } from './panelDecorations'

type TitleRecord = { type: string; title: string }

export function panelTitleLabel(record: TitleRecord, decoration?: PanelDecoration): string {
  const title = panelRowLabel(record)
  return decoration?.retitle?.(title) ?? title
}

export interface PanelTitleProps {
  record: TitleRecord
  decoration?: PanelDecoration
  worktreeKey?: string
  iconSize?: number
  className?: string
  textClassName?: string
  iconClassName?: string
  onDoubleClick?: MouseEventHandler<HTMLSpanElement>
  /** An inline rename field replaces the text while keeping its icon/status. */
  children?: ReactNode
}

const ATTENTION_COLOR = 'color-mix(in srgb, var(--activity-orange) 80%, var(--text-primary))'

/** One rendering for panel labels: logo/type icon, title and activity. A
 *  panel waiting for the user shows it in the title's color; the worktree hue
 *  is carried by the tab, so attention takes the text. */
export function PanelTitle({ record, decoration, worktreeKey, iconSize = 12, className = '', textClassName = '', iconClassName = '', onDoubleClick, children }: PanelTitleProps) {
  const full = useWorktreeColor(worktreeKey)
  // Softened toward the normal text color so the hue reads without glowing.
  const color = decoration?.attention ? ATTENTION_COLOR : full ? `color-mix(in srgb, ${full} 60%, var(--text-primary))` : undefined
  const title = panelTitleLabel(record, decoration)
  return <span className={`flex min-w-0 flex-1 items-center gap-1.5 ${className}`}>
    <span className={`shrink-0 ${iconClassName}`}><PanelIcon type={record.type} size={iconSize} logo={decoration?.logo} logoAlt={decoration?.logoAlt} /></span>
    {children ?? <ShimmerText className={`min-w-0 flex-1 truncate ${textClassName}`} active={!!decoration?.busy} color={color} data-attention={decoration?.attention ? 'true' : undefined} onDoubleClick={onDoubleClick}>{title}</ShimmerText>}
  </span>
}

export function PanelIcon({ type, size, logo, logoAlt }: { type: string; size: number; logo?: string | null; logoAlt?: string | null }) {
  const [failed, setFailed] = useState(false)
  useEffect(() => { setFailed(false) }, [logo])
  if (logo && !failed) return <img src={logo} alt="" title={logoAlt ?? undefined} width={size} height={size} className="block object-contain" style={{ width: size, height: size }} draggable={false} onError={() => setFailed(true)} />
  const icon = panelDefinition(type)?.icon
  return <Icon name={isIconName(icon) ? icon : 'plus'} size={size} />
}

/** Read live decorations once per list, not once per title or recorded edit. */
export function usePanelTitles(workspaceId: string | null | undefined) {
  const decorations = usePanelDecorations(workspaceId ?? '')
  const { worktreeOf } = usePanelWorktrees(workspaceId)
  const theme = useTheme()
  return useMemo(() => {
    const worktreeKey = (record: PanelRecord) => worktreeOf(record)?.color
    return {
      decorations,
      tint: (record: PanelRecord) => worktreeColor(worktreeKey(record), theme),
      label: (record: PanelRecord) => panelTitleLabel(record, decorations[record.id]),
      props: (record: PanelRecord): PanelTitleProps => ({
        record,
        decoration: decorations[record.id],
        worktreeKey: worktreeKey(record),
      }),
    }
  }, [decorations, worktreeOf, theme])
}
