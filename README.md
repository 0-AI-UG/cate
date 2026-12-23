# Cate: native Rust rewrite

Cate is a workspace for people and coding agents: terminals, agents, editors,
browsers and reviews on a shared canvas. This branch holds the native
implementation. The Electron application is on `main`.

[`docs/architecture.md`](docs/architecture.md) says where code belongs and
which rules always hold; tests define what Cate does.
[CONTRIBUTING.md](CONTRIBUTING.md) covers setup, checks, running, native tests
and releases.

## Quick start

Install [rustup](https://rustup.rs/) and your platform's native compiler, then:

```sh
cargo xtask setup
cargo xtask doctor
cargo xtask check
cargo xtask test
cargo xtask dev --native --fresh    # the macOS app with throwaway data
```

## Running the engine on a host

```sh
cate-engine serve /absolute/project --data-root /absolute/private/data
```

Keep the data root outside the project. The process prints its readiness as
JSON and stops cleanly on SIGINT and SIGTERM. `cate-engine inspect <project>
--data-root <data>` prints the paths it uses, among them the workspace's
`runtime_directory`.

**Restore a damaged document.** Back it up while the workspace is stopped,
into a private directory (mode `0700`) outside project and data root. After the
engine has set a damaged document aside, stop it and restore the copy:

```sh
cate-engine backup-document <project> --data-root <data> --to <private>/document.json
cate-engine restore-document <project> --data-root <data> --from <private>/document.json
```

**Commit without a login shell.** Commits normally use the Git setup of the
login shell. On a host without one, put these below the data root, owned by
the runtime's user (directories `0700`, files `0600`), and restart it:

| File | Holds |
|---|---|
| `device/git-config` | `user.name`, `user.email`, `commit.gpgSign` and `gpg.format`; repository settings win |
| `device/git-signing-key` | A dedicated SSH key without passphrase, for `gpg.format = ssh` |
| `device/git-openpgp/` | A dedicated keyring; also set `user.signingkey` and an absolute `gpg.openpgp.program` |
| `device/git-x509/` | A dedicated GpgSM keyring; also set `user.signingkey` and an absolute `gpg.x509.program` |

**Set your own model prices.** `agent-usage-prices.json` (mode `0600`) in the
`runtime_directory` replaces the downloaded prices, in USD per million tokens:

```json
{
  "format": 1,
  "known": {
    "provider/example-model": {
      "inputCostPerMillionTokens": 2,
      "cacheReadCostPerMillionTokens": 0.25,
      "outputCostPerMillionTokens": 8
    }
  }
}
```
