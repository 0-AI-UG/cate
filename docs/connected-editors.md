# Connected text editors

An editor whose context flows to a terminal panel (architecture 9.7: a line
from the editor to the terminal, directly or through area ports) shares a
normal working file with the agent. Agents read and write it with their usual
filesystem tools; the `cate` CLI does not provide editor content commands.

Everything below runs in the workspace's runtime (architecture 9.7):
`createConnectedEditors` in `src/workspace/relations/runtime/` decides which
editors are shared (from the document's relations and each panel type's
`relation` role) and tells their sessions; the editor session
(`src/panels/editor/session.ts`) does the saving. It applies to every client
of the workspace at once.

- An untitled editor gets a persistent `.cate/tmp/<document-id>.md` file in
  its checkout. Its title stays unchanged and the editor stays in source mode.
- An opened text file keeps its existing path.
- A connected editor autosaves edits after 300 ms.
  Disconnecting the editor stops autosave. The terminal's context delivery
  setting controls prompt context, independently of editor synchronization.
- Submitting a prompt from a terminal panel flushes the editors that flow to
  it first. A conflict or failed save does not hold the prompt back: it goes
  out, the agent reads the file as it is on disk, and the editor keeps its
  unsaved edits and shows the conflict.
- External file writes reload a clean buffer. Changes made while the buffer
  has unsaved edits mark it as conflicting; neither version is discarded, and
  any viewer resolves it in the editor view.
- Save As (also Cmd/Ctrl+S for a draft) chooses a normal destination and moves
  the panel's buffer to it. The old draft remains as recovery data; it is not
  automatically deleted. An agent already using the old path is not
  redirected. Later panel references include the new path.
- Drafts are ordinary files in the checkout, so they survive a runtime
  restart; each open buffer watches its file's directory, hidden or not.
- Image, PDF, and DOCX previews are never shared or autosaved.
- Nothing is shared while the workspace setting `panelRelationsEnabled` is off.
