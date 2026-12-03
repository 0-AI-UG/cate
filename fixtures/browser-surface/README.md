# macOS browser surface transfer fixture

The child uses accelerated CGL to draw four colors in an RGBA8 framebuffer. A GPU blit writes a separate BGRA IOSurface, and the child waits for a GL completion fence. The parent imports the surface through a transferred Mach send right and checks all four pixels with a Metal witness blit.

The launcher provides the child a private inherited Mach endpoint using an available registered service slot. It restores the original slot immediately after spawning and checks the sender PID in the kernel audit trailer. Both processes keep their normal bootstrap port. This launch sequence belongs to a single-purpose fixture that spawns one child. A desktop integration needs its own private launch path that controls which child inherits the endpoint.

From the repository root, build and run on macOS with access to the graphics device.

```sh
mkdir -p target/browser-surface
xcrun clang -fobjc-arc -Wall -Wextra -Werror \
  fixtures/browser-surface/iosurface_mach.m \
  -framework Foundation -framework CoreVideo -framework IOSurface \
  -framework Metal -framework OpenGL -lbsm \
  -o target/browser-surface/iosurface-mach
"$PWD/target/browser-surface/iosurface-mach"
```

The acceptance witness reads Metal output on the CPU to compare the expected pixels. The shared surface transfer uses the GPU throughout. Servo WebView and GPUI composition are separate integration steps.

## GPUI Metal composition

Run the native compositor tests against a byte-identical copy of the vendored
Apple package. The copy lets the vendor test compiler find the Lilex fixture
from GPUI's pinned Zed revision. The font and its license stay in the private
test directory.

```sh
stage=$(mktemp -d "$PWD/target/gpui-metal.XXXXXXXX")
vendor="$stage/third_party/gpui-sources"
fonts="$stage/third_party/assets/fonts/lilex"
mkdir -p "$vendor" "$fonts"
cp -R third_party/gpui-sources/gpui-pre-apple-0.3.12 "$vendor/"
upstream=https://raw.githubusercontent.com/zed-industries/zed/d2a4fb6ded7c470be25d1541281da3882495b65b/assets/fonts/lilex
curl --fail --silent --show-error --location --output "$fonts/Lilex-Regular.ttf" "$upstream/Lilex-Regular.ttf"
curl --fail --silent --show-error --location --output "$fonts/OFL.txt" "$upstream/OFL.txt"
(
  cd "$fonts"
  shasum -a 256 -c <<'SHA256'
8a467ad5a1941dc7c9cebaee34e3ed9364a73b48393034e363e4b528bd711d04  Lilex-Regular.ttf
a356708a399e3f54b937ec7d9b722c26dabba21365b60f95c56eb7ebca0dee40  OFL.txt
SHA256
) &&
CARGO_BUILD_JOBS=1 cargo --config "patch.crates-io.gpui-pre-apple.path='$vendor/gpui-pre-apple-0.3.12'" \
  test --locked --lib -p cate-desktop -p gpui-pre-apple --features cate-desktop/native-ui \
  metal_renderer::tests::render_ -- --test-threads=1
```

The BGRA case checks color channels, premultiplied alpha, and clipping in the
actual Metal compositor. The existing NV12 case checks the two-plane path.
Run the same command with `metal_surface_copy::tests::` as the test filter to
verify asynchronous copies into independently owned BGRA storage. The tests
change the producer buffer after copy completion, check the pixels GPUI
paints, and exercise rejection of NV12 and oversized input.
