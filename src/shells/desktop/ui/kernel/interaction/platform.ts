// Keyboard conventions follow the keyboard in front of the person: Cmd on a
// Mac keyboard, Ctrl elsewhere. Key labels and modifier-click handling ask
// here. (Window chrome asks the shell's `info.platform`: it is about the OS
// window, not the keyboard.)

export function isMacKeyboard(): boolean {
  return typeof navigator !== 'undefined' && /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent)
}
