// Linux /proc readers standing in for the ps/lsof spawns of the process scan
// (procScan.ts). Forking ps/lsof about twice a second is heavy on Linux (#246);
// reading /proc is plain async file I/O. The comm in /proc/<pid>/stat is the
// same 15-char name `ps -o comm=` prints on Linux.

import { readdir, readFile, readlink } from 'node:fs/promises'

export interface ProcTree {
  /** comm basename, keyed by pid. */
  nameByPid: Map<number, string>
  /** direct child pids, keyed by parent pid. */
  childrenByPid: Map<number, number[]>
}

/**
 * Parse one /proc/<pid>/stat line: "<pid> (<comm>) <state> <ppid> <pgrp> ...".
 * comm is wrapped in parens and may itself contain spaces and parens, so anchor
 * on the LAST ')': everything after "<close>) " is space-separated, with state
 * at index 0 and ppid at index 1.
 */
export function parseStat(content: string): { ppid: number; comm: string } | null {
  const open = content.indexOf('(')
  const close = content.lastIndexOf(')')
  if (open < 0 || close < 0 || close < open) return null
  const comm = content.slice(open + 1, close)
  const after = content.slice(close + 2).split(' ')
  const ppid = parseInt(after[1], 10)
  if (isNaN(ppid)) return null
  return { ppid, comm }
}

/** ONE pass over /proc — the no-fork equivalent of `ps -axo pid=,ppid=,comm=`. */
export async function snapshotProcessTreeProc(): Promise<ProcTree> {
  const nameByPid = new Map<number, string>()
  const childrenByPid = new Map<number, number[]>()
  let entries: string[]
  try {
    entries = await readdir('/proc')
  } catch {
    return { nameByPid, childrenByPid }
  }
  await Promise.all(
    entries.map(async (entry) => {
      if (!/^\d+$/.test(entry)) return
      let content: string
      try {
        content = await readFile(`/proc/${entry}/stat`, 'utf-8')
      } catch {
        return // process exited between readdir and read
      }
      const parsed = parseStat(content)
      if (!parsed) return
      const pid = parseInt(entry, 10)
      nameByPid.set(pid, parsed.comm)
      const siblings = childrenByPid.get(parsed.ppid)
      if (siblings) siblings.push(pid)
      else childrenByPid.set(parsed.ppid, [pid])
    }),
  )
  return { nameByPid, childrenByPid }
}

/** The pty's cwd — readlink of /proc/<pid>/cwd (the lsof -d cwd equivalent). */
export async function getCwdProc(pid: number): Promise<string | null> {
  try {
    return await readlink(`/proc/${pid}/cwd`)
  } catch {
    return null
  }
}
