const report = document.querySelector("#result");
const main = document.querySelector("main");

function require(check, message) {
  if (!check) throw new Error(message);
}

try {
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    htmlLabels: false,
    flowchart: { htmlLabels: false },
    maxTextSize: 32000,
    maxEdges: 100,
  });
  for (const [id, source, label] of [
    ["flow", 'flowchart LR\nA[Input] --> B[Preview]\nclick A "https://example.invalid/"', "Preview"],
    ["sequence", "sequenceDiagram\nAlice->>Bob: Offline message", "Offline message"],
  ]) {
    const { svg } = await mermaid.render(id, source);
    const parsed = document.createElement("template");
    parsed.innerHTML = svg;
    const element = parsed.content.firstElementChild;
    require(element instanceof SVGElement && element.querySelector("path"), id + " has no drawable SVG");
    require(element.textContent.includes(label), id + " lost its label");
    const active = element.querySelector("script,foreignObject,[onclick]");
    require(!active, id + " added " + active?.localName);
    // Strict rendering can still emit an ordinary hyperlink. This fixture
    // keeps navigation inert while a native navigation owner is absent.
    const links = element.querySelectorAll("a");
    if (id === "flow") require(links.length === 1, "expected the diagram link");
    for (const link of links) link.replaceWith(...link.childNodes);
    require(!element.querySelector("a"), id + " retained a navigation target");
    main.append(element);
    const { width, height } = element.getBoundingClientRect();
    require(width > 0 && height > 0, id + " has empty geometry");
  }

  const invalid = "flowchart LR\nA -->";
  require(await mermaid.parse(invalid, { suppressErrors: true }) === false, "invalid notation parsed successfully");
  const original = document.createElement("pre");
  original.textContent = invalid;
  main.append(original);
  require(original.textContent === invalid, "source fallback changed the notation");
  report.textContent = "PASS";
} catch (error) {
  report.textContent = "FAIL " + error.message;
}
