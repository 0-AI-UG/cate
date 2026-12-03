globalThis.MathJax = {
  loader: {
    paths: { mathjax: "./mathjax" },
    load: ["input/tex-base", "output/svg", "[tex]/ams", "ui/safe"],
  },
  output: { font: "mathjax-stix2", fontPath: "./font" },
  options: { enableMenu: false },
  startup: { typeset: false },
  tex: { packages: ["base", "ams"], maxMacros: 1000, maxBuffer: 4096 },
  svg: { fontCache: "local" },
};
