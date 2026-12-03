const report = document.querySelector("#result");
const preview = document.querySelector("main");

function check(condition, message) {
  if (!condition) throw new Error(message);
}

async function verify() {
  await MathJax.startup.promise;
  check(MathJax.version === "4.1.3", "unexpected MathJax or startup failure");
  for (const expression of [
    String.raw`\frac{1}{2} + \sum_{n=1}^3 n^2`,
    String.raw`\begin{aligned}x&=1\\ y&=2\end{aligned}`,
    String.raw`\mathfrak{Z} + \mathcal{F} + Ж`,
  ]) {
    const result = await MathJax.tex2svgPromise(expression);
    check(!result.querySelector('[data-mml-node="merror"]'), "valid TeX produced an error");
    const svg = result.querySelector("svg");
    check(svg?.querySelector("path") && svg.querySelector("use"), "visible outlines missing");
    preview.append(result);
    const { width, height } = svg.getBoundingClientRect();
    check(width > 0 && height > 0, "empty math geometry");
  }
  const invalid = String.raw`\frac{1`;
  const error = await MathJax.tex2svgPromise(invalid);
  check(error.querySelector('[data-mml-node="merror"]'), "invalid TeX rendered without an error");
  const source = document.createElement("pre");
  source.textContent = invalid;
  preview.append(source);
  check(source.textContent === invalid && !source.childElementCount, "plain source fallback changed");
}

verify().then(
  () => { report.textContent = "PASS"; },
  (error) => { report.textContent = "FAIL " + error.message; },
).then(() => fetch("/result", { method: "POST", body: report.textContent }));
