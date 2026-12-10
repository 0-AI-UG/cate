import { describe, it, expect } from 'vitest'
import { parseStat } from './procfs'

describe('parseStat', () => {
  it('extracts ppid and comm from a normal stat line', () => {
    // "<pid> (<comm>) <state> <ppid> <pgrp> ..."
    expect(parseStat('4242 (zsh) S 4200 4242 4242 0 -1 ...')).toEqual({ ppid: 4200, comm: 'zsh' })
  })

  it('handles a comm containing spaces and parens (anchors on last ")")', () => {
    expect(parseStat('99 (Web Content (1)) R 50 99 99')).toEqual({ ppid: 50, comm: 'Web Content (1)' })
  })

  it('reads the 15-char-truncated comm the kernel stores', () => {
    // Hyphenated comm names parse intact.
    expect(parseStat('7 (claude-code) S 1 7 7')).toEqual({ ppid: 1, comm: 'claude-code' })
  })

  it('returns null for malformed input', () => {
    expect(parseStat('not a stat line')).toBeNull()
    expect(parseStat('123 (sh) S notanumber')).toBeNull()
  })
})
