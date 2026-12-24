import { useEffect, useRef, useState, type ReactNode } from 'react'
import type { ExtraProps } from 'react-markdown'
import { Check, Copy } from 'lucide-react'
import { IconButton } from '../../kernel/interaction'
import { clientUi } from '@kernel/interaction'
import { MermaidBlock } from './MermaidBlock'

/** Fenced code block with a hover copy button (on clients with a clipboard);
 *  `mermaid` fences render as diagrams. */
export default function MarkdownCodeBlock({ children, node }: { children?: ReactNode } & ExtraProps) {
  const preRef = useRef<HTMLPreElement>(null)
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'error'>('idle')
  const resetTimer = useRef<ReturnType<typeof setTimeout>>()
  useEffect(() => () => clearTimeout(resetTimer.current), [])
  const code = node?.children[0]
  if (code?.type === 'element' && code.tagName === 'code'
    && Array.isArray(code.properties.className) && code.properties.className.includes('language-mermaid')) {
    const source = code.children.map((child) => (child.type === 'text' ? child.value : '')).join('')
    return <MermaidBlock source={source} fallback={<MarkdownCodeBlock>{children}</MarkdownCodeBlock>} />
  }
  const writeClipboard = clientUi().writeClipboard
  const copyLabel = copyState === 'copied' ? 'Copied' : copyState === 'error' ? 'Copy failed. Try again' : 'Copy code'
  return (
    <div className="relative group my-3">
      <pre ref={preRef} className="rounded-md bg-surface-3 border border-subtle px-4 py-3 overflow-x-auto text-[12px] leading-snug">
        {children}
      </pre>
      {writeClipboard && (
        <IconButton
          label={copyLabel}
          size={22}
          tone="muted"
          active={copyState !== 'idle'}
          onClick={async () => {
              clearTimeout(resetTimer.current)
              setCopyState('idle')
              try {
                await writeClipboard(preRef.current?.textContent ?? '')
                setCopyState('copied')
                resetTimer.current = setTimeout(() => setCopyState('idle'), 1200)
              } catch {
                setCopyState('error')
              }
            }}
          className={`absolute top-1.5 right-1.5 bg-surface-3 transition-opacity ${copyState !== 'idle' ? 'opacity-100' : 'opacity-0 group-hover:opacity-100 focus-visible:opacity-100'}`}
        >
          {copyState === 'copied' ? <Check size={12} /> : <Copy size={12} />}
        </IconButton>
      )}
    </div>
  )
}
