"""Use the audited host against private fixture pages for driver contract tests."""

import os
import sys
import tempfile
from pathlib import Path
from select import select

from connector import CLICK_PAGE, HTML, KEYBOARD_PAGE, SCROLL_PAGE, connector
from run import ROOT, build_and_run

GROWTH = """
<button id="activate" type="button" aria-label="Grow and activate"></button>
<script>
let grew = false;
fetch('/driver-grow').then(() => {
  const measured = [innerWidth, innerHeight, scrollX, scrollY];
  const before = document.documentElement.scrollHeight;
  document.body.style.minHeight = '2400px';
  grew = document.documentElement.scrollHeight > before &&
    measured.join(',') === [innerWidth, innerHeight, scrollX, scrollY].join(',');
  if (grew) fetch('/driver-grew');
});
document.querySelector('#activate').onclick = () => {
  if (grew && scrollY === 0) document.documentElement.classList.add('changed');
};
</script>
"""

WHEEL = """
<section><aside></aside></section><section><aside></aside></section>
<script>
const acknowledge = () => {
  if(scrollY > 0) fetch('/driver-scroll-ack');
  else requestAnimationFrame(acknowledge);
};
requestAnimationFrame(acknowledge);
</script>
"""

NONEDITABLE = """
<style>
button{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;opacity:0}
</style>
<button id="target" type="button" aria-label="Not editable">No editor</button>
<script>
const target = document.querySelector('#target');
let inputEvents = 0;
document.addEventListener('beforeinput', () => inputEvents++);
document.addEventListener('input', () => inputEvents++);
target.addEventListener('keydown', event => {
  if (event.key === 'Enter' && document.activeElement === target &&
      !target.isContentEditable && target.textContent === 'No editor' && inputEvents === 0) {
    document.documentElement.classList.add('changed');
  }
});
</script>
"""

NESTED = """
<style>
button{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:2;opacity:0}
iframe{position:fixed;left:1px;top:1px;width:18px;height:18px;opacity:0}
</style>
<button id="focus" type="button" aria-label="Focus nested editor"></button>
<iframe src="/driver-editor-parent" id="parent"></iframe>
<script>
const parent = document.querySelector('#parent');
document.querySelector('#focus').onclick = () => {
  parent.contentDocument.querySelector('iframe').contentDocument.querySelector('div').focus();
};
window.addEventListener('message', event => {
  const editor = parent.contentDocument.querySelector('iframe').contentWindow;
  if (event.origin === location.origin && event.source === editor && event.data === 'typed') {
    document.documentElement.classList.add('changed');
  }
});
</script>
"""

EDITOR = """
<!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
<div contenteditable tabindex=0></div>
<script>
const editor = document.querySelector('div');
editor.addEventListener('focus', () => fetch('/driver-focused'), {once:true});
editor.addEventListener('input', () => fetch('/driver-nested-input'), {once:true});
editor.addEventListener('keydown', event => {
  if (event.key !== 'Enter') return;
  fetch('/driver-nested-enter');
  event.preventDefault();
  if (document.activeElement === editor && editor.getAttribute('role') === null &&
      editor.textContent === 'Cate é') top.postMessage('typed', location.origin);
});
</script>
"""


def run_contract(private, host, protocol, variant):
    with connector(
        changed_paint=variant == "growth",
        click=variant == "growth",
        scroll=variant == "scroll",
        keyboard=variant in ("noneditable", "nested-editor"),
    ) as routed:
        page = {
            "growth": CLICK_PAGE,
            "scroll": SCROLL_PAGE,
            "noneditable": KEYBOARD_PAGE,
            "nested-editor": KEYBOARD_PAGE,
        }[variant]
        document = {
            "growth": GROWTH,
            "scroll": WHEEL,
            "noneditable": NONEDITABLE,
            "nested-editor": NESTED,
        }[variant]
        routed.routes = dict(routed.routes)
        media, _ = routed.routes[page.encode()]
        routed.routes[page.encode()] = (media, (HTML % page.encode()) + document.encode())
        if variant == "scroll":
            routed.routes[b"/driver-scroll-ack"] = (b"text/plain", b"observed")
        if variant == "nested-editor":
            routed.routes[b"/driver-editor-parent"] = (
                media, b"<!doctype html><link rel=icon href='data:,'><iframe src='/driver-editor'></iframe>"
            )
            routed.routes[b"/driver-editor"] = (media, EDITOR.encode())
            routed.routes[b"/driver-focused"] = (b"text/plain", b"observed")
            routed.routes[b"/driver-nested-input"] = (b"text/plain", b"observed")
            routed.routes[b"/driver-nested-enter"] = (b"text/plain", b"observed")
        if variant == "noneditable":
            environment = routed.environment
            routed.environment = lambda: {**environment(), "CATE_FIXTURE_DRIVER_NONEDITABLE": "1"}
        if variant in ("growth", "scroll"):
            run_ack(private, host, protocol, routed, growth=variant == "growth")
        else:
            build_and_run(private, host, False, routed, False, False, None, None, protocol)
    if variant == "growth":
        print("The original document acknowledged growth at the same viewport and scroll offset.")
    elif variant == "scroll":
        print("The original document acknowledged its changed scroll offset.")
    print(f"Native page-driver document verified: {variant}")


def run_ack(private, host, protocol, routed, growth):
    read_ack, write_ack = os.pipe()
    try:
        environment = routed.environment
        inherited = routed.inherited_fds
        page_response = routed.page_response
        name = "CATE_FIXTURE_DRIVER_GROWTH_ACK_FD" if growth else "CATE_FIXTURE_DRIVER_SCROLL_ACK_FD"
        routed.environment = lambda: {**environment(), name: str(read_ack)}
        routed.inherited_fds = lambda: (*inherited(), read_ack)
        if growth:
            routed.routes[b"/driver-grow"] = (b"text/plain", b"grow")
            routed.routes[b"/driver-grew"] = (b"text/plain", b"observed")

        def acknowledge(route):
            if route == b"/driver-grow":
                gate = routed.paint_gate[0]
                if not select([gate], [], [], 10)[0] or os.read(gate, 1) != b"\x01":
                    raise ValueError("the host did not release its baseline frame")
            elif route in (b"/driver-grew", b"/driver-scroll-ack"):
                os.write(write_ack, b"\x01")
            return page_response(route)

        routed.page_response = acknowledge
        build_and_run(private, host, False, routed, False, False, None, None, protocol)
    finally:
        os.close(read_ack)
        os.close(write_ack)


def main():
    host, protocol, variant = sys.argv[1:]
    target = ROOT / "target/browser-surface"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="page-driver-contract.", dir=target) as scratch:
        run_contract(Path(scratch), Path(host), int(protocol), variant)


if __name__ == "__main__":
    main()
