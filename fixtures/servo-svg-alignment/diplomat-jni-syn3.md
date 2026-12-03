# Diplomat and JNI macro Syn alignment

The isolated patch pins Diplomat and Diplomat Core 0.14.0, JNI Macros 0.22.4,
and JNI Sys Macros 0.4.1 from the retained candidate to Syn 3.0.10. JNI's
macro code uses APIs that remain available. Diplomat Core reads the lifetime
and mutability from Syn's shorthand receiver variant, uses the type from
each named callback argument, and fills the new fields on generated type
paths and trait bounds. [Candidate lock](../../reports/servo-embedding-probe/compatibility-syn-owners-candidate.Cargo.lock) · [Archive digests](../../reports/servo-embedding-probe/compatibility-diplomat-jni-pins.json)

For a paired smoke, unpack the archives that match the candidate lock into
two isolated workspaces under `target/`. Use Diplomat and Diplomat Runtime
0.14.0 and JNI 0.22.4 as path dependencies. Patch crates.io with path entries
for Diplomat Core 0.14.0, JNI Macros 0.22.4, and JNI Sys and JNI Sys Macros
0.4.1. Apply `diplomat-jni-syn3.patch` with `patch -p1 --fuzz=0` from the
aligned workspace. Use `diplomat-jni-smoke.rs` as the 2021-edition library
source in both workspaces and run `cargo test --locked --offline` after
resolving each lockfile against the private cache. Check all four aligned
owners resolve to Syn 3.0.10.

The smoke invokes the C wrapper generated for a borrowed Diplomat receiver
and compiles a bridge method that accepts a callback. It compares JNI method
descriptors and modified UTF-8 bytes, and checks the positions of JNI native
function table slots across versions. This smoke's JNI coverage is independent
of a running JVM. All three tests passed against both the control and aligned
locks on Apple Silicon. [Control](../../reports/servo-embedding-probe/compatibility-diplomat-jni-control-tests.log) · [Aligned](../../reports/servo-embedding-probe/compatibility-diplomat-jni-aligned-final.log) · [Resolved Syn edges](../../reports/servo-embedding-probe/compatibility-diplomat-jni-syn-edges.json)

Diplomat's upstream snapshot suite uses the Syn 2 release of `prettyplease`.
Porting that suite would also require migrating its formatter dependency and
updating the test's `syn::File` initializer.
