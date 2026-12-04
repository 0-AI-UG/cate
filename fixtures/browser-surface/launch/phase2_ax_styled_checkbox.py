"""Exercise native pointer activation through labels for visually hidden checkboxes."""

from pathlib import Path
import sys
import tempfile

root, host, compatibility, kind = sys.argv[1:]
sys.path.insert(0, str(Path(root) / "fixtures/browser-surface/launch"))
import connector as pages
import run

if kind == "nested":
    controls = b"<label aria-label='Remember me'><input id=choice type=checkbox></label>"
    hiding = b"#choice{transform:scale(0)}"
    hidden_rule = b"bounds.width === 0 && bounds.height === 0"
elif kind == "associated":
    controls = b"<input id=choice type=checkbox><label for=choice aria-label='Remember me'></label>"
    hiding = b"#choice{opacity:0}"
    hidden_rule = b"bounds.width > 0 && bounds.height > 0 && Number(getComputedStyle(choice).opacity) === 0"
else:
    raise ValueError(f"unknown styled checkbox fixture: {kind}")

page = (pages.HTML % pages.CLICK_PAGE.encode()) + controls + b"""
<script>
const choice = document.getElementById('choice');
choice.addEventListener('change', event => {
    const bounds = choice.getBoundingClientRect();
    const label = choice.labels[0];
    const labelBounds = label?.getBoundingClientRect();
    if (event.isTrusted && choice.checked && (""" + hidden_rule + b""")
        && labelBounds?.width === 16 && labelBounds.height === 16
        && label.getAttribute('aria-label') === 'Remember me') {
        fetch('/checked').then(response => {
            if (response.ok) document.documentElement.classList.add('changed');
        });
    }
});
</script>
"""
_, style = pages.CLICK_ROUTES[b"/click.css"]
stylesheet = style + hiding + b"""
#choice{position:absolute;left:0;top:0;width:16px;height:16px;appearance:none;border:0;padding:0;margin:0}
label{position:fixed;left:24px;top:24px;width:16px;height:16px;z-index:1;background:#daeaff}
"""

with tempfile.TemporaryDirectory(prefix="browser-ax-checkbox.") as private:
    with pages.connector(click=True) as fixture:
        fixture.routes = {
            b"/click": (b"text/html; charset=utf-8", page),
            b"/click.css": (b"text/css; charset=utf-8", stylesheet),
            b"/checked": (b"text/plain", b"checked"),
        }
        run.build_and_run(Path(private), Path(host), False, fixture, False, False, None, None,
                          int(compatibility))
print(f"The native surface toggled the {kind} checkbox through its visible label.")
