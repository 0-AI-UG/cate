# Servo Synstructure alignment

The final HTML-aligned audit resolves Synstructure 0.13.2 through the same
five derive packages on every release target. The isolated patch selects
Synstructure 0.14.0 and Syn 3.0.10 for those owners and preserves their
dependency features. It includes no changes to the shipping workspace.
[Exact owners by target](../../reports/servo-embedding-probe/compatibility-synstructure-owners.json)

List archive inputs with `python3 -B fixtures/servo-svg-alignment/compose.py
synstructure-pins`. Put the locked archives in a private `target/` directory.
The composer verifies every archive against the retained HTML-aligned lock
before applying the patch with zero fuzz.

```sh
compose=fixtures/servo-svg-alignment/compose.py
python3 -B "$compose" prepare-synstructure-smokes --out "$probe" --archives "$archives"
for phase in control aligned; do
  manifest="$probe/synstructure-$phase/Cargo.toml"
  cargo update --workspace --offline --manifest-path "$manifest"
  cargo test --locked --offline --manifest-path "$manifest"
done
```

Use a private Cargo home and target directory for the tests. They exercise
all five derived macros. The cases check conditional and ignored memory
fields, exact preference mutation and diff behavior, PeekPoke enum bytes,
and trace callback selection through an isolated tracer.

For the full candidate, apply `compose.py align-synstructure --out "$probe"
--archives "$archives"` to a private reconstruction with the exact
HTML-aligned lock. Resolve that workspace, replay the resulting lock, and
rerun the frozen eight-target audit. The expected graph has a single
Synstructure version. The other Syn 2 owners and the Servo license policy
remain separate gates.

To reconstruct every preceding source patch in one offline run, use
`compose.py synstructure-replay-pins` to list the required crate archives.
Put the exact archives in one directory and invoke `compose.py
replay-synstructure --out "$probe" --archives "$archives"` with an empty
private target directory. The composer validates all inputs before writing
the candidate, replays the existing stages in order, and leaves the exact
HTML lock for the Synstructure candidate resolver update.
