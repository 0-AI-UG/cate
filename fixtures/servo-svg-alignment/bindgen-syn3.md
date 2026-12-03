# Bindgen and Servo DOM struct on Syn 3

The retained Synstructure-aligned lock has two direct Syn 2 users in this
slice, Bindgen 0.72.1 and Servo DOM struct 0.8.0. The latter is the only active
consumer of Prettyplease 0.2.37. Bindgen's optional Prettyplease formatter also
shares its parsed syntax tree with the formatter. The
[candidate patch](bindgen-syn3.patch) moves both consumers to Syn 3.0.10 and
uses the published Prettyplease 0.3.0, which takes the Syn 3 AST.
[Prettyplease 0.3.0](https://docs.rs/crate/prettyplease/0.3.0)

| Archive | SHA-256 |
| --- | --- |
| `bindgen-0.72.1.crate` | `993776b509cfb49c750f11b8f07a46fa23e0a1386ffc01fb1e7d343efc387895` |
| `servo-dom-struct-0.8.0.crate` | `5a20880d53912c098a03b4d2b767403ad7a581761662ade2e50c0380d5abea00` |
| `prettyplease-0.2.37.crate` | `479ca8adacdd7ce8f1fb39ce9ecccbfe93a3f1344b3d0d97f20bc0196208f62b` |
| `prettyplease-0.3.0.crate` | `2bfe0f4c752e450fc2faf62654f1c134747922825d5b04ca717b8874f41a40c0` |

The earlier source replay pins Bindgen; the retained candidate lock pins
Servo DOM struct and Prettyplease 0.2.37. The
[crates.io registry entry](https://index.crates.io/pr/et/prettyplease) pins the
Prettyplease 0.3.0 archive, which carries MIT and Apache license files and
identifies upstream revision `49e50897b580a5b7591ead6ef73f3fe09e76d896`.

Apply the patch inside a private candidate's `servo-src` directory after
the existing Bindgen dependency and Itertools patches. Verify and extract
the Servo DOM struct archive there first. Add its path override beside the
existing Bindgen override, keeping Prettyplease 0.3.0 on the registry in the
full candidate. Resolve and freeze the candidate lock, check the formatter
archive checksum, and replay the eight-target audit.

For a focused runtime comparison, make independent private Cargo workspaces
for the control and aligned sources, seeded with the retained Synstructure
candidate lock. Both include Servo DOM struct as a workspace member. Use a
path dependency on the corresponding Bindgen tree with the `runtime` and
`prettyplease` features enabled and patch Prettyplease to the matching
verified archive. The control uses Syn 2.0.119 and Prettyplease 0.2.37.
The aligned workspace uses Syn 3.0.10 and Prettyplease 0.3.0.

Run `cargo test --locked -p servo-dom-struct --lib` in each workspace for the
upstream macro golden and rejection tests. Use
[`bindgen-syn3-smoke.rs`](bindgen-syn3-smoke.rs) as the main target of the
focused comparison. Point `LIBCLANG_PATH` at the native SDK's libclang.
The smoke generates actual bindings with AST sorting, extern-block merging,
and Prettyplease formatting enabled. Save the binding source from stdout,
compile it with `rustc --edition 2024 --test --crate-name servo_ffi_ast`,
run its generated layout tests, and compare the control and aligned output.
