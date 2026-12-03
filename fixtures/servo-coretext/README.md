# WebRender CoreText alignment

This Apple Silicon fixture verifies the WebRender glyph rasterizer from the
isolated Servo 0.8.0 candidate. It uses the recorded candidate lock and the
published [wr_glyph_rasterizer 0.70.1 archive](https://static.crates.io/crates/wr_glyph_rasterizer/wr_glyph_rasterizer-0.70.1.crate).
The probe verifies both SHA-256 values and the archive's recorded WebRender
revision before executing the source.

```sh
python3 -B fixtures/servo-coretext/run.py \
  --lock reports/servo-embedding-probe/compatibility-workspace-icu21.Cargo.lock \
  --archive /path/to/wr_glyph_rasterizer-0.70.1.crate
```

The fixture runs published and aligned controls from temporary workspaces and
rejects registry records outside the pinned candidate lock. The aligned
control updates the three Apple SDK crate dependencies to the versions used
by Cate's desktop. It enables CoreText 21's explicit `link` feature while
retaining the rasterizer's disabled default features for that dependency.
Both variants build with one job and rasterize a system font glyph into a
nonempty pixel buffer.

The focused graph covers CoreFoundation, CoreGraphics, CoreGraphics types,
CoreText, and bitflags. The result also lists remaining direct owners of old
versions in the original unfiltered Servo candidate lock. Workspace-wide
policy validation and an offscreen browser frame are separate acceptance
checks.
