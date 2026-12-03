"""Two independent local pages for the signed Browser workflow fixture."""

import sys
import tempfile
from pathlib import Path

from connector import HTML, PAGES, connector
from run import ROOT, build_and_run


ISSUE_FORM = b"""
<style>html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}</style>
<div id="workflow"></div>
<template id="issue-template">
<style>
#issue{position:fixed;left:24px;top:24px;height:16px;width:16px;z-index:1;appearance:none;
  border:0;padding:0;outline:0;background:transparent;color:transparent;caret-color:transparent}
#increment{position:fixed;left:24px;top:44px;height:16px;width:16px;z-index:1;opacity:0}
</style>
<input id="issue" aria-label="Issue title">
<button id="increment" type="button">Increment</button>
</template>
<script>
const mode = '%s';
const workflow = document.querySelector('#workflow');
const form = mode ? workflow.attachShadow({mode}) : workflow;
form.append(document.querySelector('#issue-template').content.cloneNode(true));
const issue = form.querySelector('#issue');
const expected = '%s';
const expectedClicks = %d;
const expectedRoot = mode ? form : document;
let count = 0;
let retiredButton;
function increment(event) {
  count++;
  const active = event.currentTarget;
  if (count === 1 && expectedClicks > 1) {
    retiredButton = active;
    const replacement = retiredButton.cloneNode(true);
    retiredButton.replaceWith(replacement);
    replacement.addEventListener('click', increment);
  }
  const usesFreshNode = expectedClicks === 1 || (retiredButton && !retiredButton.isConnected && active !== retiredButton);
  const matches = issue.value === expected && count === expectedClicks && usesFreshNode
    && issue.getRootNode() === expectedRoot && active.getRootNode() === expectedRoot;
  document.documentElement.classList.toggle('changed', matches);
}
form.querySelector('#increment').addEventListener('click', increment);
</script>
"""


def main():
    host_path, protocol, variant = sys.argv[1:]
    modes = {"separate-pages": (b"", b""), "shadow-pages": (b"open", b"closed")}[variant]
    target = ROOT / "target/browser-surface"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="browser-real-flows.", dir=target) as private:
        with connector() as routed:
            routed.routes = dict(routed.routes)
            routed.routes[b"/second.css"] = routed.routes[b"/first.css"]
            for page, mode, title, clicks in zip(
                PAGES, modes, (b"First issue", b"Second issue"), (2, 1), strict=True,
            ):
                key = page.encode()
                media, _ = routed.routes[key]
                routed.routes[key] = (media, (HTML % key) + (ISSUE_FORM % (mode, title, clicks)))
            build_and_run(Path(private), Path(host_path), False, routed, False, False, None, None,
                          int(protocol), workflow_isolation=True)
    print(f"Native Browser workflow verified after SPA button replacement: {variant}")


if __name__ == "__main__":
    main()
