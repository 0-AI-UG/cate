import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { readFileSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { resolve } from 'node:path'

const [tooling, ...options] = process.argv.slice(2)
if (!tooling || options.some(option => option !== '--write') || options.length > 1) {
  throw new Error('Usage: node fixtures/coverage/extract-legacy-scenarios.mjs <legacy-checkout> [--write]')
}
const ts = createRequire(resolve(tooling, 'package.json'))('typescript')
if (ts.version !== '5.9.3') throw new Error('Expected TypeScript 5.9.3 from the legacy checkout')
const path = new URL('./workflows.json', import.meta.url)
const inventory = JSON.parse(readFileSync(path, 'utf8'))
const revisions = inventory.source_snapshots
const tests = new Set(['test', 'it', 'specify', 'xtest', 'xit', 'fit'])
const suites = new Set(['describe', 'suite', 'context', 'xdescribe', 'fdescribe'])
const modes = new Set(['only', 'skip', 'fixme', 'todo', 'fails', 'concurrent', 'sequential', 'serial', 'parallel'])
const factories = new Set(['each', 'for', 'skipIf', 'runIf'])

function declarations(id, text) {
  const file = ts.createSourceFile(id, text, ts.ScriptTarget.Latest, true)
  if (file.parseDiagnostics.length) throw new Error(`Parser errors in ${id}`)
  const aliases = new Map([...tests, ...suites].map(name => [name, name]))
  for (const statement of file.statements) {
    if (!ts.isImportDeclaration(statement) || !statement.importClause) continue
    const { name, namedBindings } = statement.importClause
    if (name && statement.moduleSpecifier.text === 'node:test') aliases.set(name.text, 'test')
    if (namedBindings && ts.isNamedImports(namedBindings)) {
      for (const binding of namedBindings.elements) {
        const imported = (binding.propertyName ?? binding.name).text
        if (imported === 'describeShared') {
          if (statement.moduleSpecifier.text === '../fixtures/shared-workspace') {
            aliases.set(binding.name.text, 'describeShared')
          }
        } else if (aliases.has(imported)) {
          aliases.set(binding.name.text, aliases.get(imported))
        }
      }
    }
  }

  function callee(expr) {
    if (ts.isIdentifier(expr) && aliases.has(expr.text)) return [aliases.get(expr.text)]
    if (ts.isPropertyAccessExpression(expr)) {
      const prefix = callee(expr.expression)
      if (prefix) return [...prefix, expr.name.text]
    }
    if (ts.isCallExpression(expr) || ts.isTaggedTemplateExpression(expr)) {
      const prefix = callee(ts.isCallExpression(expr) ? expr.expression : expr.tag)
      if (prefix && factories.has(prefix.at(-1))) return prefix
    }
  }

  for (const statement of file.statements) {
    if (!ts.isVariableStatement(statement)) continue
    for (const binding of statement.declarationList.declarations) {
      const { name, initializer } = binding
      if (!ts.isIdentifier(name) || !initializer) continue
      if (ts.isConditionalExpression(initializer)) {
        const left = callee(initializer.whenTrue)
        const right = callee(initializer.whenFalse)
        if (left && right && left[0] === right[0]) aliases.set(name.text, left[0])
      } else {
        const original = callee(initializer)
        if (original?.length === 1) aliases.set(name.text, original[0])
      }
    }
  }

  const results = []
  function walk(node, groups, repeated) {
    repeated ||= ts.isIterationStatement(node, false)
      || (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)
        && ['forEach', 'map'].includes(node.expression.name.text))
    if (ts.isCallExpression(node)) {
      const [start, ...rest] = callee(node.expression) ?? []
      // The shared-workspace helper registers its callback once for each transport.
      const shared = start === 'describeShared'
      const group = shared || suites.has(start) || rest[0] === 'describe'
      const modifiers = rest.filter((name, index) => index !== 0 || name !== 'describe')
      const title = node.arguments[0]
      const staticTitle = title && ts.isStringLiteralLike(title)
      const callback = node.arguments.find(arg => ts.isArrowFunction(arg) || ts.isFunctionExpression(arg))
      const directFactory = ts.isPropertyAccessExpression(node.expression)
        && factories.has(node.expression.name.text)
      if (start && !directFactory && modifiers.every(name => modes.has(name) || factories.has(name))
          && title && (staticTitle || callback || (!group && modifiers.includes('todo')))) {
        const name = staticTitle ? title.text : null
        repeated ||= shared || modifiers.some(name => name === 'each' || name === 'for')
        if (group) {
          if (callback) walk(callback.body, [...groups, name], repeated)
          return
        }
        const { line, character } = file.getLineAndCharacterOfPosition(node.getStart(file))
        results.push({
          line: line + 1, column: character + 1, title: name, suites: groups,
          ...(!staticTitle && { title_expression: title.getText(file) }),
          registration: [start, ...rest].join('.'), ...(repeated && { repeated: true }),
        })
        return
      }
    }
    ts.forEachChild(node, child => walk(child, groups, repeated))
  }
  walk(file, [], false)
  return results
}

function swiftDeclarations(id, text) {
  const syntax = execFileSync('swiftc', ['-frontend', '-dump-parse', '-'], {
    input: text, encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'],
  })
  const [, group] = syntax.match(/^  \((?:enum|class)_decl .*? "([^"]+)"/m) ?? []
  const functions = Array.from(
    syntax.matchAll(/^    \(func_decl .*?range=\[<stdin>:(\d+):(\d+) [^\]]+\] "(test\w+|main)\(\)"( static)?/gm),
    ([, line, column, name, isStatic]) => ({
      line: Number(line), column: Number(column), title: name, suites: group ? [group] : [],
      registration: isStatic ? 'swift.main' : 'XCTest',
    }),
  )
  if (id !== 'ios/Tests/ChatArrivalTests.swift') return functions

  // This standalone harness puts its cases directly in main, one precondition
  // per line. Keep each assertion's own location and source expression.
  const [main] = functions
  if (functions.length !== 1 || main.registration !== 'swift.main' || main.title !== 'main') {
    throw new Error(`Unexpected harness entry point in ${id}`)
  }
  return text.split('\n').flatMap((line, index) => {
    const [, indent, assertion] = line.match(/^( {8})(precondition\(.+\))$/) ?? []
    return assertion ? [{
      line: index + 1, column: indent.length + 1, title: null,
      suites: [...main.suites, main.title], title_expression: assertion,
      registration: 'swift.precondition',
    }] : []
  })
}

// Read the immutable blobs in one Git process. Refuse to extract from a
// different version even when that version has the same repository path.
const requests = inventory.workflows.flatMap(({ id, source_archived: archived }) => {
  const source = archived ? `fixtures/coverage/redesign-sources/${id}` : id
  return revisions.map(ref => `${ref}:${source}`)
})
const blobs = execFileSync('git', ['cat-file', '--batch'], {
  cwd: new URL('../../', import.meta.url), input: requests.join('\n') + '\n', maxBuffer: 32 * 1024 * 1024,
})
let offset = 0
for (const entry of inventory.workflows) {
  const matches = []
  for (const ref of revisions) {
    const end = blobs.indexOf(10, offset)
    const header = blobs.toString('utf8', offset, end)
    offset = end + 1
    if (header.endsWith(' missing')) continue
    const [, kind, length] = header.split(' ')
    if (end < 0 || kind !== 'blob' || !/^\d+$/.test(length)) throw new Error(`Invalid Git response for ${entry.id}`)
    const bytes = blobs.subarray(offset, offset + Number(length))
    offset += Number(length) + 1
    if (createHash('sha256').update(bytes).digest('hex') === entry.source_sha256) matches.push([ref, bytes])
  }
  const [ref, bytes] = matches[0] ?? []
  if (!bytes) throw new Error(`Missing digest-matched source for ${entry.id}`)
  entry.source_ref = ref
  const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes)
  entry.source_scenarios = entry.id.endsWith('.swift') ? swiftDeclarations(entry.id, text) : declarations(entry.id, text)
  if (!entry.source_scenarios.length) throw new Error(`No scenarios recognized in ${entry.id}`)
}
if (offset !== blobs.length) throw new Error('Unrecognized trailing Git output')
const output = JSON.stringify(inventory, null, 2) + '\n'
if (options.includes('--write')) writeFileSync(path, output)
else if (readFileSync(path, 'utf8') !== output) throw new Error('Legacy scenario extraction differs from the inventory')
console.log(`Extracted ${inventory.workflows.reduce((count, entry) => count + entry.source_scenarios.length, 0)} declarations across ${inventory.workflows.length} digest-verified files`)
