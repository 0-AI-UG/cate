# Offline Mermaid asset fixture

The fixture extracts the Mermaid 12.3.0 standalone browser bundle and its
license from the exact published npm archive. The descriptor pins the archive,
bundle, notice, and source map. Two offline extractions produce identical
bytes. The source map identifies 65 package/version pairs across 1,255 source
entries. [Mermaid release](https://github.com/mermaid-js/mermaid/releases/tag/mermaid%4012.3.0)
[Bundle descriptor](../../assets/browser/diagrams/mermaid.json)

Supply the pinned
[npm archive](https://registry.npmjs.org/mermaid/-/mermaid-12.3.0.tgz).

```sh
python3 fixtures/mermaid-viewer/verify.py target/mermaid-12.3.0.tgz \
  --browser "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
```

The browser probe uses an ephemeral loopback server and a disposable Chromium
profile. It checks visible SVG geometry for a flowchart and sequence diagram,
keeps failed notation as copyable text, and checks that the browser requests
only the fixture scripts and the local renderer. The strict renderer preserves
an ordinary SVG link for the flowchart's external link directive. The probe
unwraps that link before attaching the diagram. Production needs its own
navigation policy.

The package-level audit checks the exact npm archives against their registry
integrity values and identifies the license text for each source-map package
version. Fastdom's notice is in its published README. Release packaging still
requires distribution notices and applicable corresponding source for bundled
components such as ELK, plus acceptance in the pinned Servo host.
[Browser evidence](../../reports/rewrite-mermaid-viewer.json)
[Package notice audit](../../reports/rewrite-mermaid-license-audit.json)
[ELK source archive and inventory](../../assets/browser/diagrams/README.md#elk-source-inventory)

## Stable MELK source comparison

The offline verifier checks the pinned Maven MELK 0.12.0 sources JAR
against the pinned Eclipse ELK release archive. It verifies the JAR
manifest's member digests and compares all ten editable members and 42
checked-in generated members byte for byte. Eight additional generated
Java files each have a trace with the corresponding release Xtend path.
The trace comparison establishes a source association. Rebuilding those
outputs and identifying the Gradle snapshot used for Mermaid's ElkJS
worker remain open.

```sh
python3 -B fixtures/mermaid-viewer/verify-melk-source.py \
  target/eclipse-elk.tar.gz target/melk-sources.jar
```

[Eclipse ELK archive pin](../../assets/browser/diagrams/elk-source.json)
[Pinned Maven sources JAR](https://repo.maven.apache.org/maven2/org/eclipse/elk/org.eclipse.elk.core.meta/0.12.0/org.eclipse.elk.core.meta-0.12.0-sources.jar)
[Member comparison](../../reports/rewrite-mermaid-melk-source.json)
[Replay and rejection tests](../../reports/rewrite-mermaid-melk-source-verification.log)
