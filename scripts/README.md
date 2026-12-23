# Scripts

Portable tasks belong in `xtask`. A script is here only when it needs a native
tool that Rust cannot drive well.

`test-native-watch-draft.py` checks on macOS that `cargo xtask dev --native
--watch` does not restart the signed app while an editor holds an unsaved
draft. It brings the app to the front and presses its controls, so run it only
while nobody uses the Mac.
