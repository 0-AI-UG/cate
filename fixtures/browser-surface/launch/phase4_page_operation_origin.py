import http.server
import json

PAGE = b"""<!doctype html><meta charset=utf-8><title>Page operation fixture</title>
<link rel=icon href='data:,'>
<style>
body { margin: 0; background: #e0efff; }
#drag { position: absolute; left: 20px; top: 160px; width: 140px; height: 85px;
  background: #42a87d; touch-action: none; user-select: none; }
</style>
<label>Fixture text <input id=text></label>
<button id=save>Save fixture</button> <a href='/documentation'>Fixture documentation</a>
<output id=saved>Unsaved</output>
<label><input id=check type=checkbox>Fixture checkbox</label>
<label>Fixture color <select id=color><option value=red>Red</option><option value=blue>Blue</option></select></label>
<button id=confirm>Open fixture dialog</button>
<p id=selection aria-label='Fixture paragraph'>Select the word cedar here.</p>
<output id=checked></output> <output id=selected></output> <output id=dialog></output>
<div id=drag>Drag fixture</div> <output id=pointer></output>
<script>
const el = id => document.getElementById(id);
el('save').onclick = () => { el('saved').textContent = 'Saved: ' + el('text').value; };
el('check').onchange = () => { el('checked').textContent = 'Checked: ' + el('check').checked; };
el('color').onchange = () => { el('selected').textContent = 'Color: ' + el('color').value; };
el('confirm').onclick = () => setTimeout(() => {
    el('dialog').textContent = confirm('Fixture confirmation') ? 'Dialog accepted' : 'Dialog dismissed';
}, 0);
el('drag').onmouseenter = () => { el('pointer').textContent = 'Hovered fixture'; };
let pressed = false;
el('drag').onmousedown = () => { pressed = true; };
el('drag').onmouseup = () => { if (pressed) el('pointer').textContent = 'Dragged fixture'; };
console.log('phase4 fixture console receipt');
fetch('/fixture-network');
</script>
"""


class PageOrigin(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path not in ('/controls', '/fixture-network'):
            self.send_error(404)
            return
        payload = PAGE if self.path == '/controls' else b'phase4 network receipt'
        self.send_response(200)
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *_):
        pass


server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), PageOrigin)
print(json.dumps({'port': server.server_port}), flush=True)
server.serve_forever()
