# Offline diagram resource stage

Stage the pinned Mermaid, MathJax, and STIX2 archives using the exact inputs
documented in the browser fixtures. The command needs no network access and
writes a new directory under `target/`.
[Mermaid inputs](../../../fixtures/mermaid-viewer/README.md)
[MathJax inputs](../../../fixtures/mathjax-viewer/README.md)

```sh
python3 assets/browser/diagrams/stage.py \
  target/mermaid-12.3.0.tgz target/mathjax-4.1.3.tgz \
  target/mathjax-stix2-font-4.1.3.tgz --output target/diagram-stage

CATE_TEST_DIAGRAM_STAGE="$PWD/target/diagram-stage" \
  cargo test --locked -p cate-browser --test host_process \
  diagram_origin_serves_only_its_pinned_resource_family_and_source -- --ignored
```

The opt-in browser host mode checks all 37 staged files against the
checked-in member pins. Each open captures one bounded UTF-8 source and
assigns a fresh origin. The host serves that source as plain text and
serves only scripts listed for the selected renderer. Staged notices
remain available for packaging review. Source maps and notices have no
resource route.

Release review of notices and applicable source obligations, the native origin
adapter, navigation, and Servo rendering remain production gates.

## Desktop packaging candidate

The candidate puts the browser's existing `resources/` tree inside
`assets/browser/diagrams/`. It assembles exact notices for all 65 package
versions identified by the pinned Mermaid source map. The notice lock
supplies each archive URL and digest. Save those archives in one directory
as `<sha256>.tgz`.
[Mermaid component notice lock](mermaid-notices.json)

```sh
python3 -B assets/browser/diagrams/package.py stage \
  target/mermaid-12.3.0.tgz target/mathjax-4.1.3.tgz \
  target/mathjax-stix2-font-4.1.3.tgz \
  --notice-archives target/mermaid-component-archives \
  --output target/diagram-package-candidate

python3 -B assets/browser/diagrams/package.py verify target/diagram-package-candidate
```

Run the distribution gate against the same stage when assembling a release.
It checks the pinned manifest and all staged bytes before rejecting any
pending reviews. It currently reports the ELK and STIX2 reviews by name.

```sh
python3 -B assets/browser/diagrams/package.py verify \
  target/diagram-package-candidate --require-complete
```

The output contains a pinned schema-2 `assets/manifest.json` with 104 asset
records, 67 of which are original or extracted license notices from
Mermaid's bundled packages. The combined Mermaid notice preserves the
renderer license and every component notice. The MathJax SVG glyph notice
retains both the Apache license and pinned upstream STIX OFL notice.
The stage verifier checks the entire tree against the locked manifest,
including files referenced as notices. The browser-host stage argument is
`target/diagram-package-candidate/assets/browser/diagrams`.

The manifest keeps ELK corresponding-source review and exact STIX2 glyph
lineage pending. Desktop packaging requires those reviews and native
renderer acceptance.
[Packaging descriptor](packaging.json)

The published STIX2 4.1.3 package metadata identifies MathJax-fonts revision
`b3b77f655ed2d9009078301626e27b56dcfa90d9`. The public source-tree request
returned HTTP 404. The published font definition names five OTF inputs.
The same 900 base outline records match each of three official STIX releases.
All 965 dynamic Bold outline records match the STIX 2.12 b168 Bold OTF among
those candidates. The upstream build still needs exact input hashes and
generator provenance.
The included STIX notice records the upstream font's license alongside the
MathJax component license.
[Published package metadata](https://registry.npmjs.org/@mathjax%2fmathjax-stix2-font/4.1.3)
[Offline glyph lineage fixture](../../../fixtures/mathjax-viewer/README.md#stix2-source-lineage)

## ELK source inventory

The pinned Mermaid sidecar map attributes 508,206 generated segments to one
ElkJS input. The embedded input bytes match both the published npm
`lib/elk.bundled.js` and the generated file at the exact npm commit. The
bundle contains the exact minified worker from that same release. The
review stage preserves the matching ElkJS source archive and inventories
645 Java, Xtend and MELK source files from the official Eclipse ELK 0.12.0
release across all ten roots the Gradle build copies.
[ElkJS release](https://github.com/kieler/elkjs/releases/tag/0.12.0)
[Eclipse ELK release](https://github.com/eclipse-elk/elk/releases/tag/v0.12.0)

Supply the six inputs from the checksum pins and the Mermaid descriptor.
The output tree contains the two source archives and their inventory under
`sources/`.
[ELK source and publication pins](elk-source.json)
[Mermaid archive and source map pins](mermaid.json)

```sh
python3 -B assets/browser/diagrams/elk-source.py \
  target/mermaid-12.3.0.tgz target/elkjs-0.12.0.tgz target/elkjs-npm.json \
  target/elkjs-attestations.json target/elkjs-source.tar.gz \
  target/eclipse-elk.tar.gz --output target/elk-source-review
```

The npm publication record binds the exact ElkJS commit and package hash.
The recorded workflow publishes already committed worker files and
only names the ElkJS checkout in its provenance materials. Tagged CI
selects Eclipse ELK's moving `master` branch for source builds, and Gradle
selects `org.eclipse.elk:org.eclipse.elk.core.meta:0.12.0-SNAPSHOT`.
The public Maven endpoint for that snapshot's metadata returned HTTP 404.
The exact ELK checkout and MELK snapshot used for the committed worker,
plus corresponding source and notices for the compiled runtime dependencies,
remain unverified. The candidate stage supports that review.
[Tagged release workflow](https://github.com/kieler/elkjs/blob/ff5771d7165445c42c408bb8a090c8035272218c/.github/workflows/publish.yml)
[Tagged CI workflow](https://github.com/kieler/elkjs/blob/ff5771d7165445c42c408bb8a090c8035272218c/.github/workflows/ci.yml)
[Tagged Gradle build](https://github.com/kieler/elkjs/blob/ff5771d7165445c42c408bb8a090c8035272218c/build.gradle)
[MELK snapshot metadata endpoint](https://central.sonatype.com/repository/maven-snapshots/org/eclipse/elk/org.eclipse.elk.core.meta/0.12.0-SNAPSHOT/maven-metadata.xml)
[Offline source inventory](../../../reports/rewrite-mermaid-elk-source.json)

### Historical build evidence

Add `--historical-elk-source target/eclipse-elk-master-at-build.tar.gz`
to the offline source inventory command to compare the release with the
pinned contemporaneous master archive. The 645 selected source files and
both notices have identical hashes across both archives.

The two jobs in the closest public CI run for the worker commit's parent
finished just before the generated files were committed. The checked CI
and publication runs expose no artifacts, and the public log API returned
HTTP 403 with an administrator requirement. The available stable MELK
0.12.0 source JAR records version 0.12.0 in its manifest. The build still
requires the resolved snapshot identity and evidence binding the committed
worker to the Java inputs.
[Closest CI run](https://github.com/kieler/elkjs/actions/runs/29235204074)
[Publication run](https://github.com/kieler/elkjs/actions/runs/29565358187)
[Stable MELK source JAR](https://repo.maven.apache.org/maven2/org/eclipse/elk/org.eclipse.elk.core.meta/0.12.0/org.eclipse.elk.core.meta-0.12.0-sources.jar)
[Historical response evidence](../../../reports/rewrite-mermaid-elk-history.json)
