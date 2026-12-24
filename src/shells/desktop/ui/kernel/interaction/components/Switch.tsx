// The drawing of an on/off switch, shared by `Toggle` (a settings row) and a
// menu row that is a switch (`MenuRow.switched`). Whoever draws it has the
// role, the state for a screen reader and the click.

export function SwitchTrack({ on, small = false }: { on: boolean; small?: boolean }): JSX.Element {
  const [track, knob, moved] = small
    ? ['h-4 w-7', 'h-3 w-3', 'translate-x-[14px]']
    : ['h-5 w-9', 'h-4 w-4', 'translate-x-[18px]']
  return (
    <span aria-hidden="true" className={`relative inline-block shrink-0 rounded-full transition-colors ${track} ${on ? 'bg-focus-blue' : 'bg-surface-6'}`}>
      <span className={`absolute left-0 top-0.5 rounded-full bg-white shadow-sm transition-transform ${knob} ${on ? moved : 'translate-x-0.5'}`} />
    </span>
  )
}
