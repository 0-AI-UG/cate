# Desktop analytics coverage audit

The pinned source at `97315bf67446bbf2e7afd82debdb44a673ae2218` matched SHA-256 `285cbfb1e24b3fdaf0613d86b22d4875524c348d9846d1ddd6dffffc12f24078`. The [six residual scenarios](mapping.json) remain pending with `cate-desktop telemetry`.

The [architecture](../../../../docs/architecture.md#18-verification-and-operations) assigns allowlisted usage events to the shell and bounds delivery, retention and shutdown. The [Rust diagnostics design](../../../../docs/rust-rewrite.md#diagnostics) calls for native HTTP delivery with scrubbed paths and URLs. The production tree has no wired telemetry submit operation, native usage payload sanitizer, event envelope, HTTP delivery worker or durable outbox. The endpoint override and legacy outbox references are in the test fixtures. The native Usage view reads workspace provider totals, so its tests do not establish analytics delivery or privacy behavior.

- 31:3 and the development branch of 118:1 previously passed using a signed native startup with sandboxed outbound traffic limited to a private loopback listener. Welcome accepted input, the listener saw zero connections from the app and the legacy queue bytes stayed unchanged. Packaged retirement of the old queue was outside that run. [Signed development control](../development_usage/signed.log)
- 50:3 already has signed first-launch and upgrade state regressions. The first launch created no analytics state, and the upgrade retained the prior version. Those runs cover local state only. [Signed local observations](../usage_decisions/state.log)
- 37:3, 91:1, 107:1 and 132:1 need the actual outbox and sender before a local receiver can drive failed delivery, accepted-prefix retention, serialized submissions and timeout replay.
- 63:3 and 75:1 need the actual native ingress and event representation before a local test can verify field caps, context ownership and stable identifiers.

The existing signed startup control compiled on the shared target with `cargo test --locked -p cate-desktop --features e2e --test phase2_desktop_startup_performance --no-run`. The current macOS console was logged in but locked with its display asleep. No native startup or external request was made for this audit.
