# Installed agent CLIs

`cargo xtask test-installed-agents` runs a pinned agent CLI on arm64 macOS
against a model fixture on loopback, in a private workspace and sandbox. It
uses no provider account and permits only the ports of the fixture and of Cate. The
`installed-*-macos-arm64.json` files pin the download URLs and SHA-256 values;
the gate refuses anything else.

```sh
cargo xtask test-installed-agents --agent codex --release <version> \
  --executable /absolute/path/to/codex
cargo xtask test-installed-agents --agent pi --release <version> \
  --node /absolute/path/to/node/bin/node \
  --package-root /absolute/path/to/installer
```

Claude Code and OpenCode take the same arguments as Codex.

Pi needs its package tree first. In a private directory, verify both installer
files and the Node archive against the pins. Copy the installer manifest and
insert the pinned `installer_lock_integrity` values into the matching
`package-lock.json` entries. Keep Node's `LICENSE` beside its `bin` directory.
Then run that Node's npm there with `ci --ignore-scripts --no-audit --no-fund
--no-update-notifier`, with a private home, cache and npm configuration.
