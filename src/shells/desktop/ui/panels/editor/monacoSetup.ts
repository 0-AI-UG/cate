// Monaco for the editor view: syntax highlighting only, the bundled editor
// worker, the Cate theme built from the active unified theme, and language
// detection. Monaco's language services (the TypeScript, JSON, CSS and HTML
// workers) are left out on purpose: Cate is not an IDE, and they cost renderer
// RAM and CPU for every open file of those types.

// `monaco-editor` resolves to its `edcore.main` entry in the renderer build
// (electron.vite.config.ts): the editor and Monarch grammars, no language services.
import * as monaco from 'monaco-editor'
import type { Theme } from '@kernel/interaction/contract'

// The Monarch grammars cover every language but JSON, whose highlighting came
// with its language service.
monaco.languages.register({ id: 'json', extensions: ['.json', '.jsonc', '.json5', '.code-workspace'], aliases: ['JSON', 'json'] })
monaco.languages.onLanguage('json', () => {
  monaco.languages.setLanguageConfiguration('json', {
    brackets: [['{', '}'], ['[', ']']],
    autoClosingPairs: [{ open: '{', close: '}' }, { open: '[', close: ']' }, { open: '"', close: '"' }],
    comments: { lineComment: '//', blockComment: ['/*', '*/'] },
  })
  monaco.languages.setMonarchTokensProvider('json', {
    tokenizer: {
      root: [
        [/"(?:[^"\\]|\\.)*"(?=\s*:)/, 'type'],
        [/"(?:[^"\\]|\\.)*"/, 'string'],
        [/-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/, 'number'],
        [/\b(?:true|false|null)\b/, 'keyword'],
        [/\/\/.*$/, 'comment'],
        [/\/\*/, 'comment', '@comment'],
        [/[{}[\],:]/, 'delimiter'],
      ],
      comment: [[/\*\//, 'comment', '@pop'], [/./, 'comment']],
    },
  })
})

let shuttingDown = false
if (typeof window !== 'undefined') {
  window.addEventListener('beforeunload', () => { shuttingDown = true }, { once: true })
}

// Written as a literal `new Worker(new URL(...))`: only that form makes Vite
// bundle the worker. A URL built apart from it shipped the raw TypeScript as a
// data: URL, the worker failed to start, and Monaco ran its work on the UI
// thread.
function createWorker(): Worker {
  if (shuttingDown) return new Worker(new URL('./workers/noop.worker.ts', import.meta.url), { type: 'module', name: 'monaco-noop' })
  return new Worker(new URL('./workers/editorService.worker.ts', import.meta.url), { type: 'module', name: 'monaco-editor' })
}

const monacoGlobal = globalThis as typeof globalThis & {
  MonacoEnvironment?: Record<string, unknown> & { getWorker?: (moduleId: string, label: string) => Worker }
}
monacoGlobal.MonacoEnvironment = {
  ...(monacoGlobal.MonacoEnvironment ?? {}),
  getWorker: () => createWorker(),
}

export const CATE_MONACO_THEME = 'cate-active'

let appliedEditorTheme: Theme['editor'] | undefined

/** Only a changed editor configuration re-themes every Monaco instance. */
export function applyMonacoTheme(theme: Theme): void {
  if (appliedEditorTheme === theme.editor) return
  monaco.editor.defineTheme(CATE_MONACO_THEME, {
    base: theme.editor.base,
    inherit: true,
    rules: theme.editor.tokens.map((token) => ({
      token: token.token,
      ...(token.foreground ? { foreground: token.foreground } : {}),
      ...(token.background ? { background: token.background } : {}),
      ...(token.fontStyle ? { fontStyle: token.fontStyle } : {}),
    })),
    colors: theme.editor.colors ?? {},
  })
  monaco.editor.setTheme(CATE_MONACO_THEME)
  appliedEditorTheme = theme.editor
}

const FALLBACK_LANGUAGES: Record<string, string> = {
  ts: 'typescript', tsx: 'typescriptreact', js: 'javascript', jsx: 'javascriptreact', json: 'json',
  md: 'markdown', py: 'python', rs: 'rust', go: 'go', rb: 'ruby', yml: 'yaml', yaml: 'yaml', toml: 'toml',
  sh: 'shell', bash: 'shell', zsh: 'shell', css: 'css', scss: 'scss', less: 'less', html: 'html', htm: 'html',
  xml: 'xml', svg: 'xml', swift: 'swift', c: 'c', h: 'c', cpp: 'cpp', hpp: 'cpp', java: 'java', kt: 'kotlin',
  sql: 'sql', graphql: 'graphql', dockerfile: 'dockerfile', makefile: 'makefile',
}

export function detectLanguage(filePath: string): string {
  const ext = filePath.split('.').pop()?.toLowerCase()
  if (!ext || ext === filePath.toLowerCase()) return 'plaintext'
  for (const language of monaco.languages.getLanguages()) {
    if (language.extensions?.some((e) => e === `.${ext}` || e === ext)) return language.id
  }
  return FALLBACK_LANGUAGES[ext] ?? 'plaintext'
}

export { monaco }
