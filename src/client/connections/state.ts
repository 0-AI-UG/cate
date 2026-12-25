/** Where a machine or a workspace is, as this client sees it. Offline,
 *  incompatible and unpaired are the machine's; a workspace shows its
 *  machine's state until that is connected, then its own. */
export type ConnectionState =
  | { kind: 'connecting' }
  | { kind: 'connected'; runtimeVersion?: string }
  /** `lastSeen` is when the machine was last connected (null: never). */
  | { kind: 'offline'; lastSeen: number | null; retrying: boolean; error?: string }
  /** The runtime uses an incompatible protocol: nothing but `runtime.info` and
   *  `runtime.update` answers. */
  | { kind: 'incompatible'; runtimeVersion: string }
  /** Someone stopped it on purpose: no reconnecting until `retryNow` (which
   *  opens the workspace again, or starts the runtime where the transport
   *  can). */
  | { kind: 'stopped' }
  /** Refused: an unknown or revoked device (`unpaired`), a folder overlapping
   *  a workspace open on the same machine (`overlaps`: that one's id there and
   *  root, and whether this folder lies inside it), or another reason in
   *  `message`. */
  | { kind: 'refused'; message: string; overlaps?: { id: string; root: string; inside: boolean }; unpaired?: boolean }
  | { kind: 'closed' }
