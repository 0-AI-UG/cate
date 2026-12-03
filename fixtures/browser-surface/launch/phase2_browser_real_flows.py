"""Two independent local pages for the signed Browser workflow fixture."""

import sys
import tempfile
from pathlib import Path

from connector import HTML, PAGES, connector
from run import ROOT, build_and_run


ISSUE_FORM = b"""
<style>
#issue{position:fixed;left:24px;top:24px;height:16px;width:16px;z-index:1;appearance:none;
  border:0;padding:0;outline:0;background:transparent;color:transparent;caret-color:transparent}
#increment{position:fixed;left:24px;top:44px;height:16px;width:16px;z-index:1;opacity:0}
html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}
</style>
<input id="issue" aria-label="Issue title">
<button id="increment" type="button">Increment</button>
<script>
const issue = document.querySelector('#issue');
const expected = '%s';
const expectedClicks = %d;
let count = 0;
document.querySelector('#increment').addEventListener('click', () => {
  count++;
  document.documentElement.classList.toggle('changed', issue.value === expected && count === expectedClicks);
});
</script>
"""


def main():
    host_path, protocol = sys.argv[1:]
    target = ROOT / "target/browser-surface"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="browser-real-flows.", dir=target) as private:
        with connector() as routed:
            routed.routes = dict(routed.routes)
            routed.routes[b"/second.css"] = routed.routes[b"/first.css"]
            for page, title, clicks in zip(PAGES, (b"First issue", b"Second issue"), (2, 1), strict=True):
                key = page.encode()
                media, _ = routed.routes[key]
                routed.routes[key] = (media, (HTML % key) + (ISSUE_FORM % (title, clicks)))
            build_and_run(Path(private), Path(host_path), False, routed, False, False, None, None,
                          int(protocol), workflow_isolation=True)


if __name__ == "__main__":
    main()
