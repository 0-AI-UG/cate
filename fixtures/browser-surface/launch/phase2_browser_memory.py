"""A private manual page and an independently retained unsaved native form."""

import sys
import tempfile
from pathlib import Path

from connector import HTML, connector
from run import ROOT, build_and_run


EDITED_FORM = b"""
<style>
#draft{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;appearance:none;
  padding:0;border:0;outline:0;background:transparent;color:transparent;caret-color:transparent}
html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}
</style>
<input id=draft aria-label="Unsaved draft">
<script>
const draft = document.querySelector('#draft');
draft.addEventListener('input', () => {
    document.documentElement.classList.toggle('changed', draft.value === 'Unsaved');
});
</script>
"""


def main():
    host_path, protocol = sys.argv[1:]
    target = ROOT / "target/browser-surface"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="browser-memory.", dir=target) as private:
        with connector() as routed:
            routed.routes = dict(routed.routes)
            media, _ = routed.routes[b"/second"]
            routed.routes[b"/second"] = (media, (HTML % b"/second") + EDITED_FORM)
            routed.routes[b"/second.css"] = routed.routes[b"/first.css"]
            build_and_run(Path(private), Path(host_path), False, routed, False, False, None, None,
                          int(protocol), memory_retention=True)


if __name__ == "__main__":
    main()
