"""Controlled local documents for the signed Browser input and navigation witnesses."""

import os
import select
import sys
import tempfile
from contextlib import ExitStack
from pathlib import Path
from urllib.parse import unquote

from connector import HTML, KEYBOARD_PAGE, NAVIGATION_PAGE, connector
from run import ROOT, build_and_run


NATIVE_JS_DIALOG = """
<style>#confirm{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;opacity:0}</style>
<button id="confirm" type="button">Show dialog</button>
<script>
document.querySelector('#confirm').addEventListener('click', event => {
  const prompt = '%s' === 'prompt';
  const question = prompt ? 'Workflow label?' : 'Continue workflow?';
  const answer = prompt ? window.prompt(question, '') : window.confirm(question);
  reportFixture({question, answer, trusted: event.isTrusted}).then(() => {
    document.documentElement.classList.add('changed');
  });
}, {once:true});
</script>
"""

NATIVE_POPUP = """
<style>#open{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;opacity:0}</style>
<button id="open" type="button">Open separate tab</button>
<script>
document.querySelector('#open').addEventListener('click', event => {
  const popup = window.open('about:blank', '_blank');
  reportFixture({
    opened: popup !== null,
    opener: popup?.opener === window,
    trusted: event.isTrusted,
  }).then(() => document.documentElement.classList.add('changed'));
}, {once:true});
</script>
"""

SELECTION = {
    "signup-password-pair": """
<style>
#password,#confirmation,#retained{position:fixed;left:24px;width:16px;height:16px;opacity:0}
#password{top:24px}
#confirmation{top:44px}
#retained{left:44px;top:24px}
</style>
<input id="password" type="password" aria-label="New password" autocomplete="new-password">
<input id="confirmation" type="password" aria-label="Confirm password" autocomplete="new-password">
<input id="retained" type="password" value="already-set" aria-label="Existing password">
<script>
const pair = [document.querySelector('#password'), document.querySelector('#confirmation')];
const retained = document.querySelector('#retained');
const originallyEmpty = pair.every(field => field.value === '');
const inputCounts = [0, 0];
pair.forEach((field, index) => field.addEventListener('input', () => inputCounts[index]++));
pair[1].addEventListener('keydown', event => {
  if (event.key !== 'Enter') return;
  event.preventDefault();
  reportFixture({
    originallyEmpty,
    filled: pair.filter(field => field.value === 'synthetic-signup-20!').length,
    edited: inputCounts.map(count => count > 0),
    existingPreserved: retained.value === 'already-set',
  }).then(() => document.documentElement.classList.add('changed'));
});
</script>
""",
    "obstructed-click": """
<style>
#covered,#overlay,#disabled,#verify{position:fixed;left:24px;width:16px;height:16px;opacity:0}
#covered,#overlay{top:24px}
#overlay{z-index:2}
#disabled{top:44px}
#verify{left:44px;top:24px}
</style>
<button id="covered" type="button">Covered</button>
<div id="overlay" aria-hidden="true"></div>
<button id="disabled" type="button" disabled>Disabled</button>
<button id="verify" type="button">Verify</button>
<script>
const activations = [];
for (const id of ['covered', 'overlay', 'disabled']) {
  document.getElementById(id).addEventListener('click', event => {
    activations.push({id, trusted: event.isTrusted});
  });
}
document.getElementById('verify').addEventListener('click', event => {
  const hit = y => document.elementFromPoint(32, y)?.id;
  reportFixture({
    activations, hits: [hit(32), hit(52)], trusted: event.isTrusted,
    disabled: document.getElementById('disabled').disabled,
  }).then(() => document.documentElement.classList.add('changed'));
}, {once:true});
</script>
""",
    "native-js-confirm": NATIVE_JS_DIALOG % "confirm",
    "native-js-prompt": NATIVE_JS_DIALOG % "prompt",
    "native-js-popup": NATIVE_POPUP,
    "password-mask": """
<style>
#password{position:fixed;left:2px;top:44px;width:60px;height:18px;padding:0;border:0;
          background:white;color:black;font:12px monospace}
#change{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:2;opacity:0}
html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}
</style>
<input id="password" type="password" value="iiiiiii" aria-label="Private fixture value">
<button id="change" type="button">Change fixture value</button>
<script>
const password = document.querySelector('#password');
let edited = false;
document.querySelector('#change').addEventListener('click', () => {
  edited = !edited;
  password.value = edited ? 'WWWWWWW' : '';
  document.documentElement.classList.toggle('changed', edited);
});
</script>
""",
    "viewport-extents": """
<style>
html{scrollbar-width:none}
body{width:128px;height:200px}
#verify{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:2;opacity:0}
html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}
</style>
<button id="verify" type="button">Read page bounds</button>
<script>
const bounds = () => ({
  viewport: [innerWidth, innerHeight],
  page: [document.documentElement.scrollWidth, document.documentElement.scrollHeight],
  offset: [scrollX, scrollY],
});
document.querySelector('#verify').addEventListener('click', event => {
  const initial = bounds();
  window.addEventListener('scroll', () => {
    reportFixture({initial, current: bounds(), trusted: event.isTrusted})
      .then(() => document.documentElement.classList.add('changed'));
  }, {once:true});
  window.scrollTo(64, 136);
}, {once:true});
</script>
""",
    "file-control-metadata": """
<style>#verify{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:2;opacity:0}</style>
<input type="file" aria-label="One document" accept="application/pdf">
<input type="file" aria-label="Several images" accept="image/*" multiple>
<button id="verify" type="button">Read control metadata</button>
<script>
document.querySelector('#verify').addEventListener('click', event => {
  const fields = Array.from(document.querySelectorAll('input[type=file]'), field => ({
    label: field.getAttribute('aria-label'), accept: field.accept,
    multiple: field.multiple, empty: field.files.length === 0,
  }));
  reportFixture({fields, trusted: event.isTrusted})
    .then(() => document.documentElement.classList.add('changed'));
}, {once:true});
</script>
""",
    "native-select": """
<style>
#focus{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;opacity:0}
#country{position:fixed;left:44px;top:44px;z-index:1;opacity:0}
</style>
<button id="focus" type="button">Focus country</button>
<select id="country" aria-label="Country">
  <option value="">Pick one</option>
  <optgroup label="Europe"><option value="de">Germany</option></optgroup>
  <option value="us">United States</option>
</select>
<script>
const country = document.querySelector('#country');
const options = Array.from(country.options, option => ({
  label: option.label, value: option.value, hasBox: option.getClientRects().length > 0,
}));
const changes = [];
const keys = [];
document.querySelector('#focus').onclick = () => country.focus();
country.addEventListener('change', () => changes.push([country.value, country.selectedOptions[0].label]));
country.addEventListener('keydown', event => {
  keys.push(event.key);
  if (event.key !== 'Enter') return;
  event.preventDefault();
  reportFixture({changes, keys, options, value: country.value, focused: document.activeElement === country}).then(() => {
    document.documentElement.classList.add('changed');
  });
});
</script>
""",
    "named-value": """
<input type="text" id="editor" aria-label="Name" value="abcdef">
<script>
const editor = document.querySelector('#editor');
const original = editor.value;
editor.addEventListener('click', () => editor.select());
editor.addEventListener('keydown', event => {
  if (event.key !== 'Enter') return;
  event.preventDefault();
  const same = document.querySelector('#editor') === editor && document.activeElement === editor;
  if (original === 'abcdef' && editor.value === 'changed' && same) {
    fetch('/name-changed').then(response => {
      if (response.ok) document.documentElement.classList.add('changed');
    });
  } else {
    reportFixture({original, value: editor.value, same});
  }
});
</script>
""",
    "input-selection": """
<input type="text" id="editor" value="abcdef">
<script>
const editor = document.querySelector('#editor');
editor.addEventListener('click', () => editor.setSelectionRange(2, 4));
editor.addEventListener('keydown', event => {
  if (event.key !== 'Enter') return;
  event.preventDefault();
  if (editor.value === 'abCate éef') document.documentElement.classList.add('changed');
});
</script>
""",
    "rich-selection": """
<style>#editor{position:fixed;left:24px;top:24px;width:18px;height:16px;z-index:1;font:6px/10px sans-serif;overflow:hidden;color:transparent}</style>
<div id="editor" aria-label="Editor" contenteditable><b>bold</b> tail</div>
<script>
const editor = document.querySelector('#editor');
let selectedTail = false;
editor.addEventListener('click', () => {
  editor.focus();
  const range = document.createRange();
  range.setStart(editor.lastChild, 1);
  range.setEnd(editor.lastChild, 5);
  const selection = document.getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
  selectedTail = selection.toString() === 'tail';
});
document.addEventListener('keydown', event => {
  if (event.key !== 'Enter') return;
  event.preventDefault();
  const actual = {focused: document.activeElement === editor, selectedTail, content: editor.innerHTML, text: editor.textContent};
  if (actual.focused && selectedTail && editor.firstElementChild?.outerHTML === '<b>bold</b>' && actual.text === 'bold Cate é') {
    document.documentElement.classList.add('changed');
  } else {
    reportFixture(actual);
  }
}, true);
</script>
""",
    "retired-editor": """
<input type="text" id="editor" aria-label="Disposable editor">
<script>
const editor = document.querySelector('#editor');
let committed = null;
editor.addEventListener('input', event => {
  if (event.inputType !== 'deleteContentBackward' || editor.value !== 'Cate é') return;
  committed = editor.value;
  editor.remove();
});
document.addEventListener('keydown', event => {
  if (event.key !== 'Enter') return;
  event.preventDefault();
  if (committed === 'Cate é' && !editor.isConnected && editor.getClientRects().length === 0) {
    document.documentElement.classList.add('changed');
  } else {
    reportFixture({committed, connected: editor.isConnected, rects: editor.getClientRects().length});
  }
});
</script>
""",
    "textarea-return": r"""
<input type="text" id="editor">
<textarea id="multiline" style="position:fixed;left:2px;top:2px;width:8px;height:8px;opacity:0">firstsecond</textarea>
<script>
const editor = document.querySelector('#editor');
const multiline = document.querySelector('#multiline');
editor.addEventListener('input', event => {
  if (event.inputType === 'deleteContentBackward' && editor.value === 'Cate é') {
    multiline.focus();
    multiline.setSelectionRange(5, 5);
  }
});
multiline.addEventListener('input', () => {
  if (multiline.value === 'first\nsecond' && editor.value === 'Cate é') {
    document.documentElement.classList.add('changed');
  }
});
</script>
""",
}


FOCUS_TARGETS = {
    "textarea-focus": """
<textarea id="target" style="position:fixed;left:2px;top:2px;width:8px;height:8px;opacity:0"></textarea>
<script>
const target = document.querySelector('#target');
switchFocus(target);
</script>
""",
    "closed-shadow-focus": """
<div id="shadow-host"></div>
<script>
const scope = document.querySelector('#shadow-host').attachShadow({mode: 'closed'});
const target = document.createElement('input');
target.style.position = 'fixed';
target.style.opacity = '0';
scope.append(target);
switchFocus(target);
</script>
""",
    "frame-focus": """
<iframe id="nested" style="position:fixed;left:2px;top:2px;width:8px;height:8px;opacity:0"></iframe>
<script>
const nested = document.querySelector('#nested');
nested.addEventListener('load', () => {
  const target = nested.contentDocument?.querySelector('#target');
  if (target) switchFocus(target);
  else reportFixture({frameLoadedWithoutInput: true});
});
nested.src = '/focus-child';
document.addEventListener('keydown', event => {
  if (event.key === 'Enter') reportFixture({focusStayedOnTop: true, active: document.activeElement.id});
}, true);
</script>
""",
}


FOCUS_PREFIX = """
<input type="text" id="prior" value="abcdef">
<button type="button" id="switcher"
    style="position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:2;opacity:0">Switch focus</button>
<script>
const prior = document.querySelector('#prior');
const switcher = document.querySelector('#switcher');
prior.focus();
const priorHadFocus = document.activeElement === prior;
function switchFocus(target) {
  let focusedOnSwitch = false;
  switcher.onclick = () => {
    target.focus();
    focusedOnSwitch = target.getRootNode().activeElement === target;
  };
  target.addEventListener('keydown', event => {
    if (event.key !== 'Enter') return;
    event.preventDefault();
    const focused = target.getRootNode().activeElement === target;
    if (priorHadFocus && focusedOnSwitch && prior.value === 'abcdef' && target.value === 'Cate é' && focused) {
      document.documentElement.classList.add('changed');
    } else {
      reportFixture({priorHadFocus, focusedOnSwitch, priorValue: prior.value, targetValue: target.value, focused});
    }
  });
}
</script>
"""


WRAPPED_LINK = """
<style>
html{scroll-behavior:smooth}
#course-card{position:fixed;left:24px;top:28px;width:38px;z-index:1;font:8px/8px sans-serif}
#course-card a{position:static;color:transparent;padding-block:2px}
</style>
<div id="course-card"><a href="/second">Foundations<br>of AI<br>Course 2406</a></div>
<script>
const course = document.querySelector('#course-card a');
document.addEventListener('click', event => {
  const rects = Array.from(course.getClientRects());
  if (event.target !== course || rects.length < 3) {
    event.preventDefault();
    reportFixture({rects, x: event.clientX, y: event.clientY, target: event.target.tagName});
  }
}, true);
</script>
"""


IN_PAGE_HISTORY = """
<a href="/second" aria-label="Open another view in this document"></a>
<script>
document.querySelector('a').addEventListener('click', event => {
  event.preventDefault();
  history.pushState({view: 'second'}, '', '/second');
});
</script>
"""


DIAGNOSTICS = """
<script>
const reportFixture = detail => fetch('/action-fixture-diagnostic?' +
  encodeURIComponent(JSON.stringify(detail))).catch(() => {});
</script>
"""


IMMUTABLE_INPUT = """
<input id="editor" aria-label="Immutable input" value="original" %s>
<script>
const editor = document.querySelector('#editor');
const events = [];
editor.addEventListener('beforeinput', event => events.push(event.type));
editor.addEventListener('input', event => events.push(event.type));
document.addEventListener('keydown', event => {
  if (event.key !== 'Enter') return;
  const state = {
    value: editor.value, events, disabled: editor.disabled, readOnly: editor.readOnly,
    focused: document.activeElement === editor,
    pointerHit: document.elementFromPoint(32, 32) === editor,
  };
  reportFixture(state).then(() => {
    document.documentElement.classList.add('changed');
  });
});
</script>
"""


def report_action_result(routed, expect_diagnostic=False):
    page_response = routed.page_response
    observed_diagnostic = None

    def respond(route):
        nonlocal observed_diagnostic
        diagnostic = b"/action-fixture-diagnostic?"
        if route.startswith(diagnostic):
            response = b"text/plain", b"fixture received"
            with routed.lock:
                if expect_diagnostic:
                    if observed_diagnostic is not None:
                        raise ValueError("duplicate native action diagnostic")
                    observed_diagnostic = route
                    routed.routes[route] = response
            stream = sys.stdout if expect_diagnostic else sys.stderr
            print(f"Native page result: {unquote(route.removeprefix(diagnostic).decode())}", file=stream, flush=True)
            return response
        return page_response(route)
    return respond


def verify_loading_retirement(target, host_path, protocol):
    with tempfile.TemporaryDirectory(prefix="browser-loading.", dir=target) as private:
        with ExitStack() as cleanup, connector(navigation=True) as routed:
            started, publish_start = os.pipe()
            wait_release, release = os.pipe()
            for descriptor in (started, publish_start, wait_release, release):
                cleanup.callback(os.close, descriptor)
            environment = routed.environment
            page_response = routed.page_response
            routed.environment = lambda: {
                **environment(),
                "CATE_FIXTURE_LOADING_STARTED_FD": str(started),
                "CATE_FIXTURE_LOADING_RELEASE_FD": str(release),
            }
            routed.inherited_fds = lambda: (started, release)

            def hold_response(route):
                if route == b"/second":
                    os.write(publish_start, b"\x01")
                    if not select.select([wait_release], [], [], 5)[0]:
                        raise ValueError("the driver never released the held response")
                    if os.read(wait_release, 1) != b"\x01":
                        raise ValueError("invalid private response release")
                return page_response(route)

            def check_pages(_reloaded):
                with routed.lock:
                    assert routed.requests[b"/link"] == 1, routed.requests
                    assert routed.parsed[b"/second"] == 1, routed.parsed
                    assert all(
                        error in ("BrokenPipeError", "ConnectionResetError")
                        for error in routed.errors
                    ), routed.errors
                print("The private origin withheld headers while the driver tried to retire the loading page.")

            routed.page_response = hold_response
            routed.check_pages = check_pages
            build_and_run(Path(private), Path(host_path), False, routed, False, False,
                          None, None, int(protocol))


def main():
    host_path, protocol, variant = sys.argv[1:]
    target = ROOT / "target/browser-surface"
    target.mkdir(parents=True, exist_ok=True)
    if variant == "loading-retirement":
        verify_loading_retirement(target, host_path, protocol)
        print(f"Native routed document verified: {variant}")
        return
    if variant == "scroll-observation":
        with tempfile.TemporaryDirectory(prefix="browser-scroll-observation.", dir=target) as private:
            with connector(scroll=True) as routed:
                build_and_run(Path(private), Path(host_path), False, routed, False, False,
                              None, None, int(protocol))
        print(f"Native routed document verified: {variant}")
        return
    in_page = variant == "in-page-history"
    navigation = in_page or variant in ("wrapped-link-navigation", "history-back")
    immutable = variant in ("readonly", "disabled")
    native_window_operation = variant in ("native-js-confirm", "native-js-prompt", "native-js-popup")
    if navigation:
        page, document = NAVIGATION_PAGE, IN_PAGE_HISTORY if in_page else WRAPPED_LINK
    elif immutable:
        page, document = KEYBOARD_PAGE, IMMUTABLE_INPUT % variant
    elif variant in SELECTION:
        page, document = KEYBOARD_PAGE, SELECTION[variant]
    else:
        page, document = KEYBOARD_PAGE, FOCUS_PREFIX + FOCUS_TARGETS[variant]
    with tempfile.TemporaryDirectory(prefix="browser-actions.", dir=target) as private:
        with connector(keyboard=not navigation, navigation=navigation) as routed:
            path = page.encode()
            media, _ = routed.routes[path]
            routed.routes = dict(routed.routes)
            routed.routes[path] = (media, (HTML % path) + DIAGNOSTICS.encode() + document.encode())
            if immutable:
                environment = routed.environment
                routed.environment = lambda: {**environment(), "CATE_FIXTURE_DRIVER_NONEDITABLE": "1"}
            if variant == "obstructed-click":
                environment = routed.environment
                routed.environment = lambda: {**environment(), "CATE_FIXTURE_DRIVER_OBSTRUCTED_CLICK": "1"}
            if variant == "password-mask":
                environment = routed.environment
                routed.environment = lambda: {**environment(), "CATE_FIXTURE_DRIVER_PASSWORD_MASK": "1"}
            if variant in ("file-control-metadata", "viewport-extents"):
                environment = routed.environment
                routed.environment = lambda: {**environment(), "CATE_FIXTURE_DRIVER_READ_PAGE_STATE": "1"}
            if variant == "signup-password-pair":
                environment = routed.environment
                routed.environment = lambda: {**environment(), "CATE_FIXTURE_DRIVER_SIGNUP_PAIR": "1"}
            if variant == "named-value":
                environment = routed.environment
                routed.environment = lambda: {**environment(), "CATE_FIXTURE_DRIVER_NAMED_VALUE": "1"}
                routed.routes[b"/name-changed"] = b"text/plain", b"verified same text input"
            if in_page or variant == "history-back":
                flags = {"CATE_FIXTURE_NAVIGATE_BACK": "1"}
                if in_page:
                    del routed.routes[b"/second"]
                    del routed.routes[b"/second.css"]
                    flags["CATE_FIXTURE_NAVIGATE_IN_PAGE"] = "1"
                else:
                    routed.history_revisit = path
                environment = routed.environment
                routed.environment = lambda: {**environment(), **flags}
            if variant == "native-select":
                environment = routed.environment
                routed.environment = lambda: {**environment(), "CATE_FIXTURE_DRIVER_SELECT": "1"}
            if native_window_operation:
                environment = routed.environment
                routed.environment = lambda: {
                    **environment(),
                    "CATE_FIXTURE_DRIVER_WINDOW_OPERATION": variant.removeprefix("native-js-"),
                }
            if variant == "frame-focus":
                routed.routes[b"/focus-child"] = (
                    b"text/html; charset=utf-8",
                    b"<!doctype html><link rel=icon href='data:,'><input id='target'>",
                )
            routed.page_response = report_action_result(
                routed, expect_diagnostic=immutable or native_window_operation
                or variant in ("native-select", "obstructed-click", "signup-password-pair",
                               "file-control-metadata", "viewport-extents"),
            )
            build_and_run(Path(private), Path(host_path), False, routed, False, False, None, None, int(protocol))
    if immutable:
        print(f"The native {variant} input reported its value and event state.")
    if variant == "named-value":
        print("The original Name input reported its exact changed value on the same document.")
    if variant == "native-select":
        print("The original combobox reported its received keys and selection sequence.")
    if native_window_operation:
        print("The private page reported its JavaScript window operation.")
    print(f"Native routed document verified: {variant}")


if __name__ == "__main__":
    main()
