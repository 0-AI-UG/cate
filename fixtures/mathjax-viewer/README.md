# Offline MathJax asset fixture

The fixture stages MathJax 4.1.3 TeX and SVG components, its safe extension,
and the MathJax STIX2 4.1.3 SVG glyph tables. The checked-in descriptor pins
the exact npm archives, selected members, and staged tree. It also pins the
underlying STIX project's OFL notice. Both archive digests were verified
against the npm-published integrity values.
[Bundle descriptor](../../assets/browser/diagrams/mathjax.json)
[MathJax release](https://github.com/mathjax/MathJax-src/releases/tag/4.1.3)
[Font hosting documentation](https://docs.mathjax.org/en/v4.1/web/hosting.html)
[STIX notice](https://github.com/stipub/stixfonts/blob/744a22a4dd626cd14d75728aef34fc8ad7c85db0/OFL.txt)

Supply the pinned
[MathJax archive](https://registry.npmjs.org/mathjax/-/mathjax-4.1.3.tgz)
and [STIX2 glyph archive](https://registry.npmjs.org/@mathjax/mathjax-stix2-font/-/mathjax-stix2-font-4.1.3.tgz).

```sh
python3 fixtures/mathjax-viewer/verify.py \
  target/mathjax-4.1.3.tgz \
  target/mathjax-stix2-font-4.1.3.tgz \
  --browser "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
```

The local Chromium fixture verifies drawable SVG for a fraction and sum, an
AMS alignment, and a formula that loads three dynamic STIX2 glyph files. Its
invalid expression yields a MathJax error node and keeps the input available
as plain text. A content policy confines the fixture's resource requests to
loopback. Omitting `--browser` verifies the digests and byte-for-byte staging.
[Verification report](../../reports/rewrite-mathjax-viewer.json)

The MathJax distribution contains its Apache-2.0 license. The generated
STIX2 glyph package declares Apache-2.0 in its npm metadata and lacks its
own notice file. Release packaging still requires review of the exact
upstream fonts used to generate the glyph tables and verification in the browser host.

## STIX2 source lineage

The published font archive includes `def/mathjax-stix2.ts`. It names the
STIX Two Math OTF and four STIX Two Text OTF faces and imports
`@mathjax/font-tools` to generate their SVG tables. The tarball carries
neither those OTF files nor the source text referenced by the five inspected
SVG source maps. The public npm generator lookup, source repository lookup,
and MathJax-fonts tree at the published npm revision returned HTTP 404.
[Published registry metadata](https://registry.npmjs.org/@mathjax%2fmathjax-stix2-font/4.1.3)
[MathJax font tools documentation](https://docs.mathjax.org/en/v4.1/output/fonts.html#the-mathjax-font-tools)

The offline comparison uses FontTools 4.62.1. Save the official, pinned STIX
release ZIPs as `stix-2.12.zip`, `stix-2.13.zip`, and `stix-2.13b171.zip`
in one directory. Supply the pinned npm archive and its public version
metadata separately.
[Checksum and source pins](../../assets/browser/diagrams/stix2-lineage.json)

```sh
python3 -B fixtures/mathjax-viewer/stix2-lineage.py \
  target/mathjax-stix2-font-4.1.3.tgz target/mathjax-stix2-npm.json \
  target/stix-releases > reports/rewrite-stix2-dynamic-faces.json
```

The fixture matched 900 nonempty outline records across the five faces to
all three official releases. The outline paths also appear in the staged
browser modules. Each release yielded the same 18 advance-width differences.
The b171 math font changes the left-brace top connector values. The
generated brace record retains sizes, glyph parts and metrics and omits
those connector values.

The fixture compares all 6,137 nonempty dynamic outlines for Normal,
Bold, Italic, and Bold Italic. It checks that the readable and staged
minified modules contain the same codepoints and paths. It resolves Normal
script glyphs through the OTF's `ss01` substitution and uses the definition's
named glyphs for U+0344 and U+E250. Outline comparison normalizes contour
closure and zero-length lines.

| Dynamic SVG variant | Compared | STIX 2.12 b168 | STIX 2.13 b170 | STIX 2.13 b171 |
| --- | ---: | ---: | ---: | ---: |
| Normal | 3,238 | 3,237 | 3,237 | 3,237 |
| Bold | 965 | 965 | 960 | 958 |
| Italic | 967 | 967 | 967 | 967 |
| Bold Italic | 967 | 967 | 967 | 967 |

In Normal U+2396, the three OTFs draw an additional one-unit horizontal
segment before the contour closes. The Bold difference report identifies
seven codepoints, including the U+FB02 and U+FB04 ligatures. Exact OTF input
hashes and the generator revision still require upstream evidence. The
public npm attestation endpoint returned HTTP 404.
[Offline comparison report](../../reports/rewrite-stix2-dynamic-faces.json)
[Attestation response status and digest](../../reports/rewrite-stix2-webfont-fetch.log)
