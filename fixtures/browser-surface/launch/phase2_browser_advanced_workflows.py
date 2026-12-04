"""Private routed documents exercised by the existing signed two-slot broker."""

import os
import socket
import sys
import tempfile
from contextlib import ExitStack
from pathlib import Path

from connector import HOST, HTML, PAGES, connector
from phase2_browser_actions import DIAGNOSTICS, report_action_result
from run import ROOT, build_and_run

STYLE = b"""
<style>
html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}
.editor,.action{position:fixed;left:24px;width:16px;height:16px;z-index:2;opacity:0}
.editor{top:24px}.action{top:44px}
</style>
"""

CONTROL = b"""
<input class="editor" aria-label="Unrelated panel note" autocomplete="off">
<button class="action" type="button">Approve only this panel</button>
<script>
const editor = document.querySelector('.editor');
document.querySelector('.action').onclick = () => {
  if (editor.value === 'Second issue') {
    document.documentElement.classList.add('changed');
  }
};
</script>
"""

SCOPED_KEYS = b"""
<input class="editor" aria-label="Name" autocomplete="off">
<button class="action" type="button">Verify typed keys</button>
<script>
const editor = document.querySelector('.editor');
const inserted = [];
editor.addEventListener('input', event => inserted.push(event.data));
document.querySelector('.action').onclick = () => {
  const value = editor.value.split('').sort().join('');
  if (value === '%s') {
    document.documentElement.classList.add('changed');
  } else {
    reportFixture({expected: '%s', observed: value, inserted});
  }
};
</script>
"""

VETOED_CHECKBOX = b"""
<input class="editor" aria-label="Fixture note" autocomplete="off">
<input type="checkbox" class="action" id="cancelCheck" aria-label="Cancelled checkbox">
<script>
const choice = document.querySelector('#cancelCheck');
const editor = document.querySelector('.editor');
let unchanged = 0;
choice.addEventListener('click', event => {
  event.preventDefault();
  setTimeout(() => {
    if (choice.checked || editor.value !== 'First issue') {
      reportFixture({checked: choice.checked, note: editor.value});
      return;
    }
    unchanged += 1;
    if (unchanged === 2) {
      fetch('/checkbox-veto-confirmed');
      document.documentElement.classList.add('changed');
    }
  }, 0);
});
</script>
"""

FAILED_POST = b"""
<input class="editor" aria-label="Fixture note" autocomplete="off">
<button class="action" type="button">Break it</button>
<script>
const editor = document.querySelector('.editor');
const button = document.querySelector('.action');
button.addEventListener('click', async () => {
  if (editor.value !== 'First issue') return;
  button.disabled = true;
  console.error('checkout failed 42');
  const result = await fetch('/missing-api', {method: 'POST'});
  const expected = new URL('/missing-api', location.href).href;
  if (result.status === 404 && result.url === expected && await result.text() === 'checkout failed 42') {
    document.documentElement.classList.add('changed');
  } else {
    reportFixture({status: result.status, url: result.url, expected});
  }
}, {once: true});
</script>
"""

OFFSCREEN_LINK = b"""
<title>Snapshot visibility</title>
<style>
body{min-height:3200px}html{scrollbar-width:none}
nav{position:fixed;top:0;left:0;height:10px;overflow:hidden;font:8px/8px sans-serif}
#offscreen{position:absolute;top:3000px;left:24px;width:16px;height:16px;z-index:2;opacity:0.01}
</style>
<input class="editor" aria-label="Fixture note" autocomplete="off">
<nav>
<a href="#visible">Visible link</a>
<a href="#hidden" hidden>Hidden attribute</a>
<div style="display:none"><a href="#hidden-ancestor">Hidden ancestor</a></div>
<a href="#hidden-visibility" style="visibility:hidden">Hidden visibility</a>
<a href="#transparent" style="opacity:0">Transparent link</a>
<a href="#boxless" style="display:contents">Boxless link</a>
<a href="#zero" style="display:block;width:0;height:0;overflow:hidden">Zero size link</a>
</nav>
<a href="#offscreen" id="offscreen">Offscreen link</a>
<script>
const editor = document.querySelector('.editor');
const link = document.querySelector('#offscreen');
const initiallyOffscreen = link.getBoundingClientRect().top === 3000 && innerHeight < 3000;
let exposed = false;
let reported = false;
window.addEventListener('scroll', () => {
  if (exposed || document.elementFromPoint(32, 52) !== link) return;
  exposed = true;
  fetch('/offscreen-link-exposed');
});
link.addEventListener('click', event => {
  event.preventDefault();
  if (reported) return;
  reported = true;
  if (initiallyOffscreen && exposed && scrollY > 2900 && editor.value === 'First issue') {
    fetch('/offscreen-link-clicked').then(response => {
      if (response.ok) document.documentElement.classList.add('changed');
    });
  } else {
    reportFixture({initiallyOffscreen, exposed, y: scrollY, value: editor.value});
  }
});
</script>
"""

SIGNED_SHOP = b"""
<input class="editor" id="email" type="email" aria-label="Email" autocomplete="off">
<input class="editor" id="password" type="password" aria-label="Password" autocomplete="off" hidden>
<button class="action" id="shop" type="button">Sign in</button>
<script>
const email = document.querySelector('#email');
const password = document.querySelector('#password');
const button = document.querySelector('#shop');
let sessionReady = false;
email.oninput = () => {
  if (email.value === 'agent@example.test') {
    password.hidden = false;
    password.focus();
    if (document.activeElement === password) fetch('/shop-email-focused');
  }
};
button.onclick = async () => {
  button.disabled = true;
  if (!sessionReady) {
    const body = new URLSearchParams({email: email.value, password: password.value});
    const result = await fetch('/signin', {method: 'POST', body});
    if (result.ok && await result.text() === 'Welcome, automation user') {
      sessionReady = true;
      password.value = '';
      button.textContent = 'Add keyboard to cart';
      button.disabled = false;
      fetch('/shop-ready');
    }
    return;
  }
  const result = await fetch('/cart/add-keyboard', {method: 'POST'});
  if (result.ok && await result.text() === '1') {
    document.documentElement.classList.add('changed');
  }
};
</script>
"""

SIGNED_DOCUMENTATION = b"""
<input class="editor" aria-label="Search documentation" autocomplete="off">
<button class="action" type="button">Find documentation</button>
<script>
const editor = document.querySelector('.editor');
document.querySelector('.action').onclick = async () => {
  if (editor.value !== 'Second issue') return;
  const result = await fetch('/help-result');
  if (result.ok && await result.text() === 'Keyboard documentation') {
    document.documentElement.classList.add('changed');
  }
};
</script>
"""

MODAL = b"""
<style>
#approval{position:fixed;inset:0;width:100vw;height:100vh;max-width:none;max-height:none;
  margin:0;padding:0;border:0;background:transparent}
#approval .editor,#approval .action{position:absolute}
#approval::backdrop{background:transparent}
</style>
<button class="editor" id="open" type="button">Open approval</button>
<dialog id="approval">
  <input class="editor" aria-label="Approval note" autocomplete="off">
  <button class="action" id="approve" type="button">Approve</button>
</dialog>
<button class="action" id="verify" type="button" hidden>Verify approval</button>
<script>
const approval = document.querySelector('#approval');
const note = approval.querySelector('input');
const verify = document.querySelector('#verify');
let decision;
document.querySelector('#open').onclick = () => {
  try {
    approval.showModal();
    document.querySelector('#open').hidden = true;
    note.focus();
  } catch (error) {
    reportFixture({modal: String(error)});
  }
};
document.querySelector('#approve').onclick = () => {
  if (!approval.open || note.value !== 'First issue') {
    reportFixture({opened: approval.open, note: note.value});
    return;
  }
  decision = note.value;
  approval.close();
  verify.hidden = false;
};
verify.onclick = () => {
  if (!approval.open && decision === 'First issue') {
    fetch('/approval-confirmed');
    document.documentElement.classList.add('changed');
  }
};
</script>
"""

VIRTUAL = b"""
<style>
#feed{position:fixed;left:24px;top:44px;width:16px;height:16px;z-index:2;
      overflow:auto;scrollbar-width:none;opacity:0}
#rail{position:relative;height:6032px}
#rail button{position:absolute;left:0;width:16px;height:16px;padding:0}
</style>
<textarea class="editor" aria-label="Workflow editor"></textarea>
<div id="feed"><div id="rail"><button style="top:0" type="button">Scroll feed</button></div></div>
<script>
const editor = document.querySelector('.editor');
editor.onclick = () => editor.focus();
const feed = document.querySelector('#feed');
const rail = document.querySelector('#rail');
const oldButton = rail.querySelector('button');
const stream = fetch('/stream-chunk').then(response => response.text());
oldButton.onclick = () => {
  const text = editor.value ?? editor.textContent;
  if (text !== 'First issue') {
    reportFixture({editorText: text});
    return;
  }
  feed.scrollTop = 5400;
  const row = document.createElement('button');
  row.type = 'button';
  row.style.top = '5400px';
  row.textContent = 'Virtual item 180';
  oldButton.replaceWith(row);
  row.onclick = async () => {
    if (feed.scrollTop !== 5400 || oldButton.isConnected) return;
    if (await stream !== 'stream item 4') return;
    fetch('/virtual-row-confirmed');
    document.documentElement.classList.add('changed');
  };
};
</script>
"""

STICKY = b"""
<style>
#body{position:fixed;inset:0;overflow:auto;scrollbar-width:none;z-index:1;opacity:0}
#scroller{position:relative;height:48px}
#long-tail{height:180px}
#below{position:absolute;left:24px;top:72px;width:16px;height:16px;padding:0}
#sticky{position:sticky;bottom:0;margin-left:24px;width:16px;height:16px;padding:0}
</style>
<div id="body"><main id="scroller"><button id="below" type="button">Below the fold</button></main>
  <button id="sticky" type="button">Sticky footer</button><div id="long-tail"></div></div>
<input class="editor" aria-label="Fixture focus" autocomplete="off">
<script>
const editor = document.querySelector('.editor');
const body = document.querySelector('#body');
const below = document.querySelector('#below');
const footer = document.querySelector('#sticky');
let intercepted = 0;
footer.onclick = () => {
  if (editor.value !== 'First issue') {
    reportFixture({footerEdit: editor.value});
    return;
  }
  ++intercepted;
  body.scrollTop = 28;
  footer.hidden = true;
};
below.onclick = () => {
  if (intercepted === 1 && body.scrollTop === 28 && footer.hidden) {
    fetch('/sticky-target-confirmed');
    document.documentElement.classList.add('changed');
  }
};
</script>
"""


NESTED = b"""
<style>#parent{border:0}</style>
<input class="editor" aria-label="Parent page note" autocomplete="off">
<button id="shared-action" type="button" style="position:fixed;left:2px;top:2px;opacity:0">Top-level decoy</button>
<iframe class="action" id="parent" sandbox="allow-scripts" src="/frame-parent-first"></iframe>
<script>
const editor = document.querySelector('.editor');
const decoy = document.querySelector('#shared-action');
let decoyClicks = 0;
decoy.onclick = () => { decoyClicks++; };
let frame = document.querySelector('#parent');
let retiredFrame;
let retiredWindow;
window.addEventListener('message', event => {
  if (event.source !== frame.contentWindow || event.origin !== 'null' ||
      editor.value !== 'First issue' || event.data.isolated !== true || event.data.target !== decoy.id) return;
  if (event.data.version === 'first' && !retiredFrame) {
    retiredFrame = frame;
    retiredWindow = frame.contentWindow;
    const next = frame.cloneNode(false);
    next.src = '/frame-parent-second';
    next.addEventListener('load', () => fetch('/frame-replacement-ready'), {once:true});
    frame.replaceWith(next);
    frame = next;
  } else if (event.data.version === 'second' && retiredFrame) {
    const detached = !retiredFrame.isConnected;
    const newWindow = event.source !== retiredWindow;
    if (detached && newWindow && decoyClicks === 0) {
      document.documentElement.classList.add('changed');
    } else {
      reportFixture({detached, newWindow, decoyClicks});
    }
  }
});
</script>
"""

FRAME_PARENT = b"""<!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
<style>body{margin:0}iframe{display:block;width:16px;height:16px;border:0}</style>
<iframe id="nested" src="/frame-nested-%s"></iframe>
<script>
window.addEventListener('message', event => {
  if (event.source === document.querySelector('#nested').contentWindow && event.origin === 'null') {
    parent.postMessage(event.data, '*');
  }
});
</script>
"""

FRAME_NESTED = b"""<!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
<style>body{margin:0}button{width:16px;height:16px;padding:0}</style>
<button id="shared-action" type="button" aria-label="Nested action">Go</button>
<script>
document.querySelector('#shared-action').onclick = event => {
  let isolated = false;
  try { void top.document; } catch (error) { isolated = error.name === 'SecurityError'; }
  parent.postMessage({version: '%s', isolated, target: event.currentTarget.id}, '*');
};
</script>
"""

ORIGIN_FRAMES = b"""
<style>#frame{border:0}</style>
<input class="editor" aria-label="Parent page note" autocomplete="off">
<iframe class="action" id="frame"></iframe>
<script>
const editor = document.querySelector('.editor');
const frame = document.querySelector('#frame');
const cross = new URL('CROSS_ORIGIN');
let sameComplete = false;
window.addEventListener('message', event => {
  if (event.source !== frame.contentWindow || !event.data.complete) return;
  if (editor.value !== 'First issue') {
    reportFixture({input: editor.value, origin: event.origin, payload: event.data});
    return;
  }
  if (event.origin === location.origin && event.data.accessible && !sameComplete) {
    sameComplete = true;
    frame.addEventListener('load', () => fetch('/frame-replacement-ready'), {once:true});
    frame.src = cross.href;
  } else if (sameComplete && event.origin === cross.origin && !event.data.accessible &&
             event.data.text === 'Cross-frame action complete') {
    document.documentElement.classList.add('changed');
  } else {
    reportFixture({origin: event.origin, payload: event.data, sameComplete});
  }
});
frame.addEventListener('load', () => fetch('/frame-first-ready'), {once:true});
frame.src = '/same-origin-action';
</script>
"""

ORIGIN_ACTION = b"""<!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
<style>body{margin:0}button{width:16px;height:16px;padding:0}</style>
<button type="button" aria-label="%s">Go</button>
<script>
const button = document.querySelector('button');
button.onclick = () => {
  let accessible = false;
  try { accessible = Boolean(parent.document); } catch (error) {
    if (error.name !== 'SecurityError') throw error;
  }
  button.textContent = button.getAttribute('aria-label') + ' complete';
  parent.postMessage({complete: true, accessible, text: button.textContent}, '*');
};
</script>
"""


VIRTUAL_RECEIPTS = {
    b"/stream-chunk": b"stream item 4",
    b"/virtual-row-confirmed": b"selected virtual row 180",
}

VARIANTS = {
    "modal": (MODAL, {b"/approval-confirmed": b"approved"}),
    "vetoed-checkbox": (VETOED_CHECKBOX, {b"/checkbox-veto-confirmed": b"unchecked"}),
    "failed-post": (FAILED_POST, {b"/missing-api": b"checkout failed 42"}),
    "offscreen-link": (OFFSCREEN_LINK, {b"/offscreen-link-clicked": b"clicked link"}),
    "shop-and-documentation": (SIGNED_SHOP, {
        b"/signin": b"Welcome, automation user",
        b"/cart/add-keyboard": b"1",
        b"/help-result": b"Keyboard documentation",
    }),
    "virtual-editor": (VIRTUAL, VIRTUAL_RECEIPTS),
    "rich-editor": (VIRTUAL.replace(
        b'<textarea class="editor" aria-label="Workflow editor"></textarea>',
        b'<div class="editor" contenteditable tabindex="0" aria-label="Rich text editor"></div>',
    ), VIRTUAL_RECEIPTS),
    "sticky-footer": (STICKY, {b"/sticky-target-confirmed": b"selected exposed target"}),
    "nested-frame": (NESTED, {}),
    "origin-frames": (ORIGIN_FRAMES, {}),
    "interleaved-keys": (SCOPED_KEYS % (b"abcde", b"abcde"), {}),
}


def main():
    host, protocol, variant = sys.argv[1:]
    document, receipts = VARIANTS[variant]
    target = ROOT / "target/browser-surface"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="browser-advanced-workflows.", dir=target) as private:
        with connector() as routed, ExitStack() as cleanup:
            routed.routes = dict(routed.routes)
            if variant in ("origin-frames", "shop-and-documentation"):
                second_origin = cleanup.enter_context(socket.socket(socket.AF_INET, socket.SOCK_STREAM))
                second_origin.bind(("127.0.0.1", 0))
                second_port = second_origin.getsockname()[1]
            if variant == "origin-frames":
                same_route = b"/same-origin-action"
                cross_route = b"/cross-origin-action"
                routed.alternate_ports[cross_route] = second_port
                cross = b"http://" + HOST + b":" + str(second_port).encode() + cross_route
                document = document.replace(b"CROSS_ORIGIN", cross)
                content_type = b"text/html; charset=utf-8"
                routed.routes[same_route] = (content_type, ORIGIN_ACTION % b"Same-frame action")
                routed.routes[cross_route] = (content_type, ORIGIN_ACTION % b"Cross-frame action")
            # Both slots start with the same paint witnesses. Only native
            # input to their own controls can produce the final paint.
            routed.routes[b"/second.css"] = routed.routes[b"/first.css"]
            other = CONTROL
            if variant == "interleaved-keys":
                other = SCOPED_KEYS % (b"VWXYZ", b"VWXYZ")
            if variant == "shop-and-documentation":
                other = SIGNED_DOCUMENTATION
                for route in (b"/second", b"/second.css", b"/help-result"):
                    routed.alternate_ports[route] = second_port
                for route in (b"/signin", b"/cart/add-keyboard"):
                    routed.request_overrides[route] = (b"POST", b"200 OK")
                routed.expected_bodies[b"/signin"] = b"email=agent%40example.test&password=private-fixture-value"
                cookie = b"cate_fixture_shop=accepted"
                routed.response_cookies[b"/signin"] = b"Set-Cookie: " + cookie + b"; HttpOnly; SameSite=Lax\r\n"
                routed.required_cookies[b"/cart/add-keyboard"] = cookie
            for page, html in zip(PAGES, (document, other), strict=True):
                route = page.encode()
                media, _ = routed.routes[route]
                routed.routes[route] = (media, (HTML % route) + STYLE + DIAGNOSTICS.encode() + html)
            for route, receipt in receipts.items():
                routed.routes[route] = (b"text/plain", receipt)
            if variant == "failed-post":
                routed.request_overrides[b"/missing-api"] = (b"POST", b"404 Not Found")
            if variant == "nested-frame":
                for name in (b"first", b"second"):
                    routed.routes[b"/frame-parent-" + name] = (media, FRAME_PARENT % name)
                    routed.routes[b"/frame-nested-" + name] = (media, FRAME_NESTED % name)
            gates = {}
            if variant in ("nested-frame", "origin-frames"):
                gates[b"/frame-replacement-ready"] = "CATE_FIXTURE_WORKFLOW_REPLACEMENT_ACK_FD"
            if variant == "origin-frames":
                gates[b"/frame-first-ready"] = "CATE_FIXTURE_WORKFLOW_INITIAL_ACK_FD"
            if variant == "offscreen-link":
                gates[b"/offscreen-link-exposed"] = "CATE_FIXTURE_WORKFLOW_SCROLL_ACK_FD"
            if variant == "shop-and-documentation":
                gates[b"/shop-email-focused"] = "CATE_FIXTURE_WORKFLOW_EMAIL_ACK_FD"
                gates[b"/shop-ready"] = "CATE_FIXTURE_WORKFLOW_REPLACEMENT_ACK_FD"
            if gates:
                readers = {}
                writers = {}
                for route, variable in gates.items():
                    reader, writer = os.pipe()
                    cleanup.callback(os.close, reader)
                    cleanup.callback(os.close, writer)
                    readers[variable] = reader
                    writers[route] = writer
                    routed.routes[route] = (b"text/plain", b"ready")
                environment = routed.environment
                inherited = routed.inherited_fds
                page_response = routed.page_response
                routed.environment = lambda: {
                    **environment(), **{name: str(fd) for name, fd in readers.items()},
                    **({"CATE_FIXTURE_WORKFLOW_SHOP": "1"} if variant == "shop-and-documentation" else {}),
                }
                routed.inherited_fds = lambda: (*inherited(), *readers.values())

                def acknowledge(route):
                    if route in writers:
                        os.write(writers[route], b"\x01")
                    return page_response(route)

                routed.page_response = acknowledge
            routed.page_response = report_action_result(routed)
            build_and_run(Path(private), Path(host), False, routed, False, False,
                          None, None, int(protocol),
                          workflow_isolation=2 if variant == "interleaved-keys" else 1)
            if variant == "failed-post":
                print("The private origin served one POST /missing-api with HTTP 404.")
            if variant == "origin-frames":
                print("The two clicked child documents used distinct private HTTP origins.")
            if variant == "shop-and-documentation":
                print("The shop verified the private login and cart cookie, and the other origin served documentation.")
    print(f"Native advanced workflow verified: {variant}")


if __name__ == "__main__":
    main()
