import http.server
import json
import pathlib


page = b"""<!doctype html><meta charset=utf-8><title>Browser upload controls</title>
<link rel="icon" href="data:,">
<h1>Browser upload controls</h1>
<label>Files <input type="file" id="files" multiple></label>
<output id="selected">Selected files: none</output>
<section role="region" aria-label="Drop zone" id="drop" style="padding: 25px">
  Drop workspace files here
</section>
<output id="dropped">Dropped files: none</output>
<button id="choose">Choose a picture</button>
<button id="reset">Reset picture</button>
<input type="file" id="picture" hidden>
<output id="picked">Picked files: none</output>
<script>
const files = document.querySelector('#files');
const drop = document.querySelector('#drop');
const picture = document.querySelector('#picture');
async function report(event, label, fileList) {
    const files = Array.from(fileList, file => file.name);
    const response = await fetch('/events', {
        method: 'POST',
        headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({event, files})
    });
    if (response.ok) {
        document.querySelector('#' + event).textContent = label + ': ' + files.join(', ');
    }
}
files.onchange = () => report('selected', 'Selected files', files.files);
drop.ondragover = event => event.preventDefault();
drop.ondrop = event => {
    event.preventDefault();
    report('dropped', 'Dropped files', event.dataTransfer.files);
};
document.querySelector('#choose').onclick = () => picture.click();
document.querySelector('#reset').onclick = () => {
    picture.value = '';
    document.querySelector('#picked').textContent = 'Picked files: none';
};
picture.onchange = () => report('picked', 'Picked files', picture.files);
</script>
"""

events = pathlib.Path("events.jsonl")
events.touch(exist_ok=False)


class UploadOrigin(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/":
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(page)))
        self.end_headers()
        self.wfile.write(page)

    def do_POST(self):
        size = int(self.headers.get("Content-Length", "0"))
        if self.path != "/events" or not 0 < size <= 4096:
            self.send_error(400)
            return
        receipt = json.loads(self.rfile.read(size))
        with events.open("a") as log:
            print(json.dumps(receipt), file=log)
        self.send_response(204)
        self.end_headers()

    def log_message(self, *_):
        pass


server = http.server.HTTPServer(("127.0.0.1", 0), UploadOrigin)
print(json.dumps({"port": server.server_port}), flush=True)
server.serve_forever()
