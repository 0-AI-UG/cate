"""Verify real nested DOM state before a native browser slot retirement attempt."""

import base64
import io
from pathlib import Path
import sys
import tempfile
import wave

from connector import COLORS, CSS, connector
from run import ROOT, build_and_run

FORMS = ("editable", "clean", "dirty-input", "dirty-textarea", "dirty-select", "restored")
MEDIA = ("media-playing", "media-paused")
MEDIA_FAILURES = (
    "media-not-supported", "media-not-allowed", "media-timeout", "media-not-advancing", "media-error",
)
PAGE = """<!doctype html><meta charset=utf-8><title>Browser shadow lifecycle</title>
<link rel=icon href="data:,"><link rel=stylesheet href="/shadow-style.css"><aside></aside>
<button id="activate">Begin shadow fixture</button><div id="host"></div>
<script>
const test = '%s';
const outer = document.querySelector('#host').attachShadow({mode:'open'});
const inner = document.createElement('div');
outer.append(inner);
const shadow = inner.attachShadow({mode:'open'});

function formState() {
    if (test === 'editable') {
        shadow.innerHTML = '<div contenteditable="true">Editable text</div>';
        return shadow.querySelector('div').isContentEditable ? test : 'invalid-state';
    }
    shadow.innerHTML = '<input value="original"><textarea>original</textarea>' +
                       '<select><option selected>A</option><option>B</option></select>';
    const input = shadow.querySelector('input');
    const textarea = shadow.querySelector('textarea');
    const select = shadow.querySelector('select');
    if (test === 'dirty-input') input.value = 'unsaved';
    if (test === 'dirty-textarea') textarea.value = 'unsaved';
    if (test === 'dirty-select') select.selectedIndex = 1;
    if (test === 'restored') {
        input.value = 'unsaved';
        textarea.value = 'unsaved';
        select.selectedIndex = 1;
        input.value = input.defaultValue;
        textarea.value = textarea.defaultValue;
        select.selectedIndex = 0;
    }
    const observed = [input.value !== input.defaultValue, textarea.value !== textarea.defaultValue,
                      select.options[1].selected !== select.options[1].defaultSelected];
    const expected = ['dirty-input', 'dirty-textarea', 'dirty-select'].map(name => test === name);
    return observed.every((value, index) => value === expected[index]) ? test : 'invalid-state';
}

async function mediaState() {
    const audio = document.createElement('audio');
    audio.muted = true;
    audio.loop = true;
    shadow.append(audio);
    audio.src = 'data:audio/wav;base64,%s';
    if (test === 'media-paused') {
        audio.pause();
        return audio.muted && audio.paused ? test : 'invalid-state';
    }
    const actual = await Promise.race([
        audio.play().then(async () => {
            const before = audio.currentTime;
            await new Promise(resolve => setTimeout(resolve, 125));
            return !audio.ended && !audio.paused && audio.muted && audio.currentTime > before
                ? test : 'media-not-advancing';
        }, error => {
            if (error.name === 'NotSupportedError') return 'media-not-supported';
            if (error.name === 'NotAllowedError') return 'media-not-allowed';
            return 'media-error';
        }),
        new Promise(resolve => setTimeout(() => resolve('media-timeout'), 1500)),
    ]);
    return actual;
}

document.querySelector('#activate').addEventListener('click', async () => {
    const state = test.startsWith('media-') ? await mediaState() : formState();
    const response = await fetch('/observed/' + state);
    if (response.ok) document.documentElement.classList.add('changed');
}, {once:true});
</script>
"""
STYLE = CSS % COLORS + b"""
#host{position:fixed;left:2px;top:2px;opacity:0}
#activate{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;appearance:none;
          overflow:hidden;padding:0;border:0;outline:0;background:transparent;color:transparent}
html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}
"""


def silent_wave():
    buf = io.BytesIO()
    with wave.open(buf, "wb") as stream:
        stream.setparams((1, 2, 8000, 0, "NONE", "not compressed"))
        stream.writeframes(bytes(8000))
    return base64.b64encode(buf.getvalue()).decode()


def main():
    executable, protocol, scope = sys.argv[1:]
    assert scope in ("media", "forms")
    states = MEDIA if scope == "media" else FORMS
    wave_data = silent_wave() if scope == "media" else ""
    target = ROOT / "target/browser-surface"
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="browser-shadow.", dir=target) as private:
        with connector() as routed:
            routed.routes = {b"/shadow-style.css": (b"text/css; charset=utf-8", STYLE)}
            for state in states:
                routed.routes[f"/shadow/{state}".encode()] = (
                    b"text/html; charset=utf-8", (PAGE % (state, wave_data)).encode(),
                )
            for state in (*states, *MEDIA_FAILURES, "invalid-state"):
                routed.routes[f"/observed/{state}".encode()] = (b"text/plain", b"observed")

            def check_pages(_reloaded):
                with routed.lock:
                    assert not routed.errors, routed.errors
                    for state in states:
                        assert routed.requests[f"/shadow/{state}".encode()] == 1, routed.requests
                    observed = {
                        path.decode().removeprefix("/observed/"): count
                        for path, count in routed.requests.items() if path.startswith(b"/observed/")
                    }
                    print(f"Native nested DOM proofs: {observed}")
                    assert sum(observed.values()) == len(states), observed

            routed.check_pages = check_pages
            build_and_run(
                Path(private), Path(executable), False, routed, False, False, None, None,
                int(protocol), shadow_lifecycle=1 if scope == "media" else 2,
            )


if __name__ == "__main__":
    main()
