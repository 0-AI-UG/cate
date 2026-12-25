// Whether a command is on the PATH, without running it.

import fs from 'node:fs'
import path from 'node:path'

export function commandOnPath(command: string, env: NodeJS.ProcessEnv, platform: NodeJS.Platform = process.platform): boolean {
  const windows = platform === 'win32'
  // Windows names it `Path`, and adds an extension to what is typed.
  const dirs = (env.PATH ?? (windows ? env.Path : undefined) ?? '').split(windows ? ';' : ':').filter(Boolean)
  const names = windows ? (env.PATHEXT ?? '.COM;.EXE;.BAT;.CMD').split(';').map((extension) => command + extension) : [command]
  return dirs.some((dir) => names.some((name) => {
    const file = path.join(dir, name)
    try {
      if (!fs.statSync(file).isFile()) return false
      if (!windows) fs.accessSync(file, fs.constants.X_OK)
      return true
    } catch { return false }
  }))
}
