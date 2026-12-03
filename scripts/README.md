# Platform scripts

Use Rust xtask for portable orchestration. Place platform packaging, signing and
CI entry points here only where native tools require them. No release or signing
script exists in this bootstrap; packaging tasks fail until implemented.
