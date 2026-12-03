# Terminal screen fuzzing

`terminal_screen` mutates JSON and binary screen packets. For decoded packets
it checks encoding round trips and binary canonicality. It installs a matching
screen before exercising decoded deltas and a late frame-relative patch failure.
Rejected deltas must preserve the whole last accepted frame. The initial corpus
contains a binary snapshot and a JSON delta with a scroll and a cell patch.

Use the nightly pinned in `fuzz/rust-toolchain.toml` and [cargo-fuzz
0.13.2](https://github.com/rust-fuzz/cargo-fuzz/releases/tag/0.13.2) in the
runner's private toolchain. The crates.io archive for cargo-fuzz 0.13.2 has
SHA-256 `5acfd01930e49823e58c30dd8012d3338a620377d7c7d4cc140ca4b2169400e2`.
Build from the repository root with the pinned `rustc`, `cargo`, and `cargo-fuzz`
on `PATH` and a private `CARGO_HOME` containing the locked dependencies.

```sh
cargo fetch --locked --offline --manifest-path fuzz/Cargo.toml
mkdir -p target
run=$(mktemp -d "$PWD/target/terminal-screen-fuzz.XXXXXXXX")
mkdir "$run/corpus" "$run/artifacts"
cp fuzz/seeds/terminal_screen/* "$run/corpus/"
fuzz_host=$(rustc -vV | sed -n 's/^host: //p')
CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=2 cargo fuzz build \
  --sanitizer address --target "$fuzz_host" --target-dir "$run/build" terminal_screen
"$run/build/$fuzz_host/release/terminal_screen" "$run/corpus" \
  -artifact_prefix="$run/artifacts/" -runs=10000 -max_len=65536 -timeout=5 -rss_limit_mb=1024
```

Pass one input file to the built executable to replay it. Preserve minimized
regression inputs under `fixtures/`, and keep generated corpora and binaries
under `target/`. The platform's fixed protocol regressions run with
`cargo test --locked -p cate-protocol --test terminal_screen` from the shipping
workspace using its stable pin. Framed transport, document operations, path
normalization, and provider parsers still need targets.
