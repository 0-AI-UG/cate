import http.server
import json
import pathlib
import sys
from email import policy
from email.parser import BytesParser

root = pathlib.Path(sys.argv[1])
page = b"""<!doctype html><meta charset=utf-8><title>Upload fixture</title>
<link rel="icon" href="data:,">
<form method="post" action="/receive" enctype="multipart/form-data">
  <label>Attachment <input name="attachment" type="file"></label>
  <button>Submit attachment</button>
</form>
<output id="selected">Nothing selected</output>
<script>
document.querySelector('input').addEventListener('change', event => {
    document.querySelector('#selected').textContent =
        event.target.files[0]?.name ?? 'Nothing selected';
});
</script>
"""


class UploadOrigin(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/upload":
            self.send_error(404)
            return
        self.html(page)

    def do_POST(self):
        if self.path != "/receive":
            self.send_error(404)
            return
        length = int(self.headers.get("Content-Length", "0"))
        if not 0 < length <= 4096:
            self.send_error(400)
            return
        body = self.rfile.read(length)
        header = "Content-Type: " + self.headers.get("Content-Type", "")
        message = BytesParser(policy=policy.default).parsebytes(
            header.encode() + b"\r\n\r\n" + body
        )
        parts = list(message.iter_parts())
        if len(parts) != 1 or parts[0].get_param("name", header="Content-Disposition") != "attachment":
            self.send_error(400)
            return
        file = parts[0]
        with (root / "uploads.jsonl").open("a") as log:
            print(json.dumps({"name": file.get_filename(), "bytes": list(file.get_payload(decode=True))}), file=log)
        self.html(b"<!doctype html><title>Upload received</title><h1>Upload received</h1>")

    def html(self, body):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


server = http.server.HTTPServer(("127.0.0.1", 0), UploadOrigin)
print(json.dumps({"port": server.server_port}), flush=True)
server.serve_forever()
