# Servo 0.8.0 input method source replay

The routed Browser host uses the reviewed Servo 0.8.0 sources. This replay
checks the original crate archive digests and compares the relevant patched
files with their archived copies. It prints the routing and editing code
without building Servo or launching a browser. Run it from the repository
root with Bash and an existing routed stage. Adjust `stage` to use a
different copy of that stage.

```bash
set -euo pipefail
stage=target/servo-dev-stage
(
  cd "$stage/registry"
  shasum -a 256 -c <<'SUMS'
58a502704ce2fee976f20ee6192c575a3a77dfe844431f83cd4946da6e524985  servo-0.8.0.crate
b6c3e52be4165b3f98b992f384156b049d30b769004a96cf52903ea27cd32f9b  servo-script-0.8.0.crate
76d97f10b2d5979cd0ff330ab257a69addcf08e853811f6f97ff12db5f7468af  servo-embedder-traits-0.8.0.crate
327d28714f0dcbb946844c83995ca01926d103c2bcbf6c6797f3f09c7893b4ea  servo-constellation-0.8.0.crate
SUMS
)

archive_source() {
  local crate=$1 source_name=$2
  tar -xOf "$stage/registry/$crate-0.8.0.crate" "$crate-0.8.0/$source_name"
}

match_staged() {
  local crate=$1 source_name
  shift
  for source_name in "$@"; do
    archive_source "$crate" "$source_name" |
      cmp "$stage/patched-sources/$crate-0.8.0/$source_name" -
    printf 'Source matches archive: %s/%s\n' "$crate" "$source_name"
  done
}

match_staged servo tests/input_methods.rs webview.rs webview_delegate.rs
match_staged servo-script \
  dom/document/document_event_handler.rs \
  dom/document/document_embedder_controls.rs \
  dom/document/editing.rs \
  dom/html/form_controls/htmlinputelement.rs \
  dom/html/form_controls/htmltextareaelement.rs \
  dom/html/form_controls/text_input.rs

archive_source servo-embedder-traits input_events.rs |
  rg -n -A 5 'pub enum ImeEvent'
archive_source servo-constellation constellation_webview.rs |
  rg -n -A 19 'fn target_pipeline_id_for_input_event'

servo_src="$stage/patched-sources/servo-0.8.0"
script_src="$stage/patched-sources/servo-script-0.8.0"
rg -n -A 26 'pub fn notify_input_event\(' "$servo_src/webview.rs"
rg -n -A 10 'fn show_embedder_control\(' "$servo_src/webview_delegate.rs"
rg -n -A 51 'fn handle_ime_event' "$script_src/dom/document/document_event_handler.rs"
rg -n -A 4 'EditingAction::(StartComposition|EndComposition|InsertCompositionText)' \
  "$script_src/dom/document/editing.rs" "$script_src/dom/html/form_controls/text_input.rs"
rg -n -A 3 'This is a CSS pixel rect' "$script_src/dom/document/document_embedder_controls.rs"
rg -n -A 55 'fn test_simple_composition' "$servo_src/tests/input_methods.rs"
```

- The WebView sends point-free IME events to the currently focused frame.
  The document resolves the focused element again for each event. A change
  in DOM focus between events can therefore move the composition to a
  different control or iframe.
- `Update` replaces the selection in an input or textarea and selects the
  new text. `End` clears the selection and ignores its own text for editing.
  The upstream test covers two updates followed by an end containing the
  same text as the last update. A different final candidate needs another
  update before the end. Clearing the marked text with an empty update
  cannot restore the replaced selection. `Dismissed` moves DOM focus to
  the viewport.
- With document editing enabled, an update in a contenteditable editing
  host uses the ordinary `inserttext` command. Start and end have no
  editing action there. Repeated updates can append text as the insertion
  point advances.
- The show/hide callbacks report an input method control ID scoped to a
  WebView, frame pipeline and control instance. The position in the show
  callback is a focus-time border box in frame-local CSS pixels. Its source
  calls out the missing conversion to WebView device pixels.

For text controls, a focused-control ID can address a repeatable Servo
operation on the owning script pipeline. Start captures the original
selection and the text it replaces. Updates replace only the owned marked
range. Commit installs the final candidate and cancel restores the
original text and selection. The script handler needs to recheck ownership
after DOM event listeners run, because a listener can change focus,
selection or content. Retire the script session on blur, removal or
navigation and reject late operations. Native candidate placement also
needs a current caret rectangle in WebView device pixels.

Host tests should cover a distinct final candidate after repeated updates,
cancellation over a nonempty backward selection, a supplementary Unicode
character in a marked range, cancellation of `compositionstart`, and a
late commit after focus moves to a second input or iframe. Test both an
input and a textarea and assert the DOM event order and selection offsets.
A separate macOS acceptance run needs actual marked-text input and should
verify candidate placement and focus retirement on the displayed Browser
page.
