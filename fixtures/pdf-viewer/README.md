# Offline PDF.js asset fixture

The fixture stages Mozilla's official PDF.js 6.5.438 generic distribution
under `target/`. The stage includes the viewer, localizations, styles, images,
document and rendering workers, character maps, standard fonts, an ICC profile,
WASM decoders and their JavaScript fallbacks. The viewer defaults disable
embedded scripts, forms, editing and upstream preference overrides. The demo
document and QuickJS assets are excluded.

## Range transport and worker memory

The range retention probe uses a retained pinned stage and a local Chromium
binary. It verifies the stage manifest and the two PDF.js modules against their
digests. It then renders a synthetic 24 MiB PDF in a dedicated browser worker,
counts the delivered ranges, and samples live typed-array backing stores in the
worker after explicit garbage collection. It closes a second load after the
range response headers arrive while the server still holds the body, and
requires `AbortError` before any of that body reaches PDF.js. The allocation
measurement reports JavaScript backing-store size. The test runs with a
temporary browser profile and a loopback-only origin.

```sh
python3 -B fixtures/pdf-viewer/range-retention.py \
  --stage target/pdf-preview-398/pdf \
  --browser '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
```

## Pinned assets

Supply these exact archives for staging and the offline check. The bundle
descriptor pins all three archives, the staged tree digest, and the exact manifest
bytes. [Bundle descriptor](../../assets/browser/pdf/bundle.json)

| Input | SHA-256 |
| --- | --- |
| [Mozilla PDF.js 6.5.438 distribution](https://github.com/mozilla/pdf.js/releases/download/v6.5.438/pdfjs-6.5.438-dist.zip) | `fcbe9ba21d9911843e3502adc178a7f549a524a4055f887bedc942e5490c6ba1` |
| [Liberation Fonts 1.07.4 original source](https://deb.debian.org/debian/pool/main/f/fonts-liberation/fonts-liberation_1.07.4.orig.tar.gz) | `ad98b7498dc2992f7f0868f79b65ce4a720a3acdb63ab3f1f1cb6881117a5406` |
| [Debian source packaging and copyright](https://deb.debian.org/debian/pool/main/f/fonts-liberation/fonts-liberation_1.07.4-11.debian.tar.xz) | `45ea32aab7eed82061493edbf5ef621d6fd7f074cb79ae45206014913ca5f313` |

Mozilla identifies its four bundled Liberation Sans fonts as 1.07.4
fonts under GPL v2 with the Liberation font exception. The font order is built
into PDF.js's glyph metrics. The stage preserves the exact font bytes and their
upstream notice. It places the original SFD archive, Debian's source packaging
including its patch series, and the exact `DEBIAN-COPYRIGHT` notice under
`assets/browser/pdf/font-source/`. Both archive digests match Debian's source
control record. [Mozilla font provenance](https://github.com/mozilla/pdf.js/blob/v6.5.438/external/standard_fonts/README.md)
[Debian source control record](https://deb.debian.org/debian/pool/main/f/fonts-liberation/fonts-liberation_1.07.4-11.dsc)

Use FontTools 4.62.1 to compare the compiled faces directly with the four
corresponding FontForge source files. Each face has 681 matching advance
widths and 668 matching Unicode mappings, including SFD aliases. The
fixture also checks the version, name records and design grid. It reports
the source-only Cyrillic alternates and the digest of each input member.
[FontForge format reference](https://fontforge.org/docs/techref/sfdformat.html#outline-character-data)
[Offline comparison report](../../reports/rewrite-pdf-liberation-lineage.json)

```sh
python3 -B fixtures/pdf-viewer/liberation-lineage.py \
  target/pdfjs-6.5.438-dist.zip target/liberation-fonts-1.07.4.tar.gz
```

All four PDF.js faces match the bytes in Debian's `fonts-liberation` package
`1:1.07.4-11`. The offline replay verifies the package and corresponding
Debian patch archive, applies the patch series without fuzz, and matches the
patched SFD modification times to those embedded in the four TTFs. It also
matches Debian's packaged copyright record to the source archive. The
packaged fonts still carry the Liberation GPL v2 exception.

| Additional fixture input | SHA-256 |
| --- | --- |
| [Debian binary package](https://deb.debian.org/debian/pool/main/f/fonts-liberation/fonts-liberation_1.07.4-11_all.deb) | `efd381517f958b01969343634ffcbdd60056be7779af84c6f53a005090430204` |
| [Debian buildinfo](https://buildinfos.debian.net/buildinfo-pool/f/fonts-liberation/fonts-liberation_1.07.4-11_all.buildinfo) | `9f218eeaea238712768a907aa40ee8671bd34730d07e2f150c2d9d4fc8f8db33` |

```sh
python3 -B fixtures/pdf-viewer/liberation-rebuild.py \
  target/pdfjs-6.5.438-dist.zip target/liberation-fonts-1.07.4.tar.gz \
  target/fonts-liberation_1.07.4-11_all.deb \
  target/fonts-liberation_1.07.4-11.debian.tar.xz \
  target/fonts-liberation_1.07.4-11_all.buildinfo --work-dir target
```

The historical build used Debian amd64, `fontforge-nox` `1:20190801~dfsg-2`,
FontTools `4.2.4-1`, and `SOURCE_DATE_EPOCH=1582410033`. The Makefile calls
`fontforge -script scripts/fontexport.pe -ttf` with the source filenames.
Two runs against independently unpacked and Debian-patched sources with
FontForge 20251009 produced identical TTFs. The comparison records three raw
table differences from the release for each face. The cmap records and all
mappings agree, and the decoded head record differs only in the checksum
adjustment. Repeat this comparison by passing both generated `src` paths to
`--repeat-outputs`. The FontForge macOS disk image used for the test has
SHA-256 `ba9f883389188d822a36cd447e9a9940a2bf4c4254f49f9fa3aa622a69b73110`.
Exact regeneration with the historical Debian toolchain remains open.
[FontForge macOS disk image](https://github.com/fontforge/fontforge/releases/download/20251009/FontForge-2025-10-09-MacOS.app.dmg)
[FontForge license](https://github.com/fontforge/fontforge/blob/c41bdb922285f35defd1e1385adfd13bde1ab32a/LICENSE)
[Rebuild and byte comparison report](../../reports/rewrite-pdf-font-rebuild.json)
[Modern generator log](../../reports/rewrite-pdf-font-modern-build.log)

Create a release input tree from the three archives without network access.

```sh
python3 assets/browser/pdf/stage.py \
  target/pdfjs-6.5.438-dist.zip \
  target/liberation-fonts-1.07.4.tar.gz \
  target/fonts-liberation_1.07.4-11.debian.tar.xz \
  --output target/pdfjs-6.5.438
cargo xtask assets --check-pdf target/pdfjs-6.5.438
```

The new directory contains the payload under `assets/browser/pdf/`, shared
notices under `assets/licenses/pdfjs-6.5.438/`, and a schema-2
`assets/manifest.json` for this PDF.js bundle. Each row pins the staged file
and its notice. The untouched MPL-licensed viewer translations and icons
carry Mozilla's exact MPL notice. The stage preserves the decoder notices
and the corresponding Liberation sources.

The asset checker verifies the exact overlay, enumerates the staged tree,
and checks every asset and notice digest.

Run the fixture against independently generated stages.

```sh
python3 fixtures/pdf-viewer/verify.py \
  target/pdfjs-6.5.438-dist.zip \
  target/liberation-fonts-1.07.4.tar.gz \
  target/fonts-liberation_1.07.4-11.debian.tar.xz \
  --browser "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
```

Without `--browser`, the command verifies the archives, stages two byte-identical
file trees, and checks the stylesheet, locale, CMap, font and license inputs.
With `--browser`, a disposable Chromium profile renders two generated PDFs over
loopback through a real module worker. The text fixture checks exact extracted
text, visible canvas pixels and the standard-font request. The scanned-page
fixture checks that the page contains only an embedded Flate-compressed RGB
image and that all four interior color samples appear on the canvas. The probe
also requests the CMap and ICC resources, compiles WASM decoders, and imports
their JavaScript fallbacks. The loopback server serves the staged directory
under a restrictive content policy.

App bundle embedding and document-origin authorization have separate fixtures.
Passing `--browser-host target/servo-dev-stage/cate-browser-host` in addition
to `--browser` and using Node with its built-in `WebSocket` adds a complete
viewer check. The fixture uploads an image-only document over the host's
private bootstrap pipe and serves the unchanged staged viewer entry, worker,
assets and document through that pipe. A test-only loopback bridge adds the
same response policy planned for the native origin adapter. The browser
checks that the viewer toolbar and page exist, scripting is disabled, and the
canvas contains all four image colors. It requires the loading task to hold a
real `Worker` port. The probe also checks the exact header bytes
through an explicit HTTP range, retires the origin, verifies a later read is
unavailable, and confirms the host exits after the launcher closes its pipe.
The report includes the host binary digest and the served routes and statuses.

Native acceptance remains a separate gate. The pinned Servo 0.8.0 sources
expose `ProtocolRegistry`, but derive `ImmutableOrigin` through
`Url::origin()` and allocate a fresh opaque identity for a non-special scheme
such as `cate-pdf`. The pinned PDF.js `isSameOrigin` also treats a serialized
`null` origin as cross-origin. Its `getWorkerSrc` then creates a `blob:` wrapper,
which the planned `worker-src 'self'` policy excludes for an opaque document.
The native adapter must verify origin identity and initiator handling alongside
the viewer's `self` policy and module worker.

The following command replays worker URL selection from the exact pinned PDF.js
ZIP and checks the corresponding Servo source paths against the reviewed stage.

```sh
python3 -B fixtures/pdf-viewer/verify-origin.py /path/to/pdfjs-6.5.438-dist.zip \
  --stage target/servo-dev-stage
```

The replay uses the original `isSameOrigin` and `getWorkerSrc` functions in Node.
It checks the decoded blob wrapper for `cate-pdf` and direct module selection
for an HTTPS same-origin control. The source check verifies archive digests,
the exact Servo revision, and the corresponding files in patched packages.
It also records that Servo checks CSP before response interception, that the
interceptor can replace the response slot, and that the default same-origin
check has an exception for protocols marked fetchable. Native initiator and
origin handling, CSP enforcement and on-screen rendering remain acceptance
gates for the PDF route.

### Large PDF transport and worker storage fixtures

The range bootstrap fixture opens a PDF through the pinned PDF.js
`PDFDataRangeTransport`. The initial `206` supplies the capture length and
first chunk. Every subsequent response must match the same capture and exact
byte span. The fixture checks truncated responses, cancellation, and the cap
of four concurrent ranges at up to 1 MiB each.

The worker fixture imports a private copy of the pinned worker with an
opt-in chunk store. It checks the resident payload cap, independent stream
cursors, and per-read limits for contiguous copies. Both fixtures use the
verified PDF stage with the pinned generic modules.

```sh
node --test fixtures/pdf-viewer/range-bootstrap.test.mjs \
  fixtures/pdf-viewer/worker-storage.test.mjs
```

The joined fixture runs the pinned client, worker manager, and complete
viewer in a private range-only mode. It exercises a 25 MiB PDF with distant
page objects and cross-reference data. The worker issues one request at a
time. Malformed ranges, exceeded budgets, and cross-reference recovery
settle without requesting the rest of the document. Full download, save,
signature extraction and page export are unavailable in this mode.

```sh
node --test fixtures/pdf-viewer/{range-bootstrap,worker-storage,worker-manager,viewer-range-overlay,bounded-preview}.test.mjs
python3 -B fixtures/pdf-viewer/run-bounded-preview.py --viewer \
  --stage target/pdf-preview-398/pdf \
  --browser '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
```

The complete viewer test checks exact pixels from both pages, verifies the
server received only range GETs, and retires the capture on close. It
reported 263,111 bytes of raw worker storage and a 65,536-byte in-flight
peak. Its asset server uses loopback and a certificate scoped to the fixture.
Native Servo asset admission, the signed Files capture path, and aggregate
renderer and decoder memory remain acceptance gates.

[Complete viewer result](../../reports/rewrite-405-bounded-viewer-chrome.json)
[Client and worker tests](../../reports/rewrite-405-bounded-preview-node.log)

### Native origin probe

In a private candidate workspace prepared through the frozen final Servo lock,
run `attach-frame-probe` before building. A fresh `attach-routed-surface` or
`attach-main-resource-outcome` composition also includes the fixture, so it can
skip the `attach-frame-probe` command below. Use the candidate's toolchain and
offline Cargo cache. On macOS the probes need IOSurface access.

```sh
repo="$(pwd)"
candidate="/absolute/path/to/prepared-candidate-under-target"
python3 -B fixtures/servo-svg-alignment/compose.py attach-frame-probe --out "$candidate"
(
  probe_profile="$(mktemp -d "$repo/target/servo-pdf-origin-test.XXXXXX")" || exit
  trap 'rm -rf -- "$probe_profile"' EXIT
  cd "$candidate/workspace" || exit
  CATE_SERVO_PDF_PROBE_PROFILE="$probe_profile" cargo test --locked --offline --jobs 1 \
    -p cate-browser --features servo-frame-probe --bin cate-browser-host \
    pdf_origin_routes_a_real_module_worker_in_the_native_webview -- --ignored --nocapture
)
```

The origin probe paints a known pixel only after a dedicated Servo WebView loads the
intercepted HTTPS document, starts a same-origin module worker, and receives its
origin from a worker import. It checks that the policy blocks inline JavaScript
and that the interceptor denies cross-origin requests, unlisted paths, and a
fetch to a worker-only route.

For the pinned viewer probe, use a fresh profile again and provide the
verified stage containing `assets/manifest.json` and the generated scanned
fixture. Set `CATE_SERVO_PDF_ASSETS` and `CATE_SERVO_PDF_SCAN` to those absolute
paths. Generate the scan in the private candidate directory with the same
fixture as the viewer replay.

```sh
PYTHONPATH="$repo/fixtures/pdf-viewer" python3 -B -c \
  'from pathlib import Path; import sys; from verify import scanned_pdf; Path(sys.argv[1]).write_bytes(scanned_pdf())' \
  "$candidate/probe.pdf"
```

Use `pdf_viewer_renders_captured_scan_in_the_native_webview` as the test filter.
The probe captures and retires the document through the browser host controls.
It reads the pinned viewer and scan through the private resource reader and
requires the toolbar, a dedicated worker, the four scan colors, and an exact
206 range response. The Desktop PDF panel has a separate application acceptance
gate.

The WASM decoder checks exercise loading and compilation.
