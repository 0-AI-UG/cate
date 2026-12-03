use super::Result;
use cate_foundation::prepare_private_directory;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) struct Server {
    pub directory: PathBuf,
    pub curl: PathBuf,
    child: Child,
    port: u16,
}

impl Server {
    pub fn start(root: &Path) -> Result<Self> {
        let directory = root.join("loopback-feed");
        prepare_private_directory(&directory)?;
        fs::write(directory.join("openssl.conf"), CERTIFICATE)?;
        crate::run(
            Command::new("/usr/bin/openssl")
                .args([
                    "req", "-newkey", "rsa:2048", "-nodes", "-x509", "-days", "1", "-config",
                ])
                .arg(directory.join("openssl.conf"))
                .arg("-keyout")
                .arg(directory.join("tls.key"))
                .arg("-out")
                .arg(directory.join("tls.crt"))
                .env_clear(),
        )?;
        let curl = directory.join("curl");
        fs::write(&curl, CURL)?;
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o700))?;
        let ready = directory.join("port");
        let child = Command::new("/usr/bin/python3")
            .args(["-I", "-B", "-c", HTTPS])
            .current_dir(&directory)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(fs::File::create(&ready)?)
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut server = Self {
            directory,
            curl,
            child,
            port: 0,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if server.child.try_wait()?.is_some() {
                return Err("loopback app feed exited before readiness".into());
            }
            let bytes = fs::read_to_string(&ready)?;
            if bytes.ends_with('\n')
                && let Ok(port) = bytes.trim().parse::<u16>()
                && port != 0
            {
                server.port = port;
                return Ok(server);
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err("loopback app feed readiness deadline".into())
    }

    pub fn url(&self, path: &str) -> String {
        format!("https://127.0.0.1:{}/{path}", self.port)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const CERTIFICATE: &str = r#"
[req]
prompt = no
distinguished_name = identity
x509_extensions = extensions
[identity]
CN = Cate App Feed Fixture
[extensions]
basicConstraints = critical,CA:TRUE
keyUsage = critical,digitalSignature,keyEncipherment,keyCertSign
subjectAltName = IP:127.0.0.1
"#;

const CURL: &str = r#"#!/bin/sh
[ "$1" = --disable ] || exit 2
shift
directory=${0%/*}
if [ -e "$directory/hold-archive" ]; then
    for argument in "$@"; do
        case "$argument" in
            */bundle.tar.gz) printf '%s\n' "$$" > "$directory/transfer-pid";;
        esac
    done
fi
exec /usr/bin/curl --disable --no-buffer --cacert "$directory/tls.crt" "$@"
"#;

const HTTPS: &str = r#"
import http.server
import os
import ssl
import time

class Feed(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path not in ('/feed.json', '/feed.sig', '/invalid.sig', '/large.json', '/bundle.tar.gz'):
            self.send_error(404)
            return
        with open('requests', 'a', encoding='utf-8') as log:
            log.write(self.path + '\n')
        if self.path == '/bundle.tar.gz' and os.path.exists('hold-archive'):
            with open('bundle.tar.gz', 'rb') as body:
                self.send_response(200)
                self.send_header('Content-Length', str(os.fstat(body.fileno()).st_size))
                self.end_headers()
                self.wfile.write(body.read(1))
                deadline = time.monotonic() + 10
                while os.path.exists('hold-archive') and time.monotonic() < deadline:
                    time.sleep(0.01)
            return
        super().do_GET()

    def log_message(self, *_):
        pass

with http.server.HTTPServer(('127.0.0.1', 0), Feed) as server:
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain('tls.crt', 'tls.key')
    server.socket = tls.wrap_socket(server.socket, server_side=True)
    print(server.server_port, flush=True)
    server.serve_forever()
"#;
