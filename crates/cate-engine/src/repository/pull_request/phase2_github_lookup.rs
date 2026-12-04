use super::*;
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    process::Command,
};

const CERTIFICATE_CONFIGURATION: &str = r#"
[req]
distinguished_name = identity
prompt = no
[identity]
CN = api.github.com
[authority]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign
[server]
subjectAltName = DNS:api.github.com
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = serverAuth
"#;

const PRIVATE_HTTPS: &str = r#"
import http.server
import json
import pathlib
import ssl
import sys

root = pathlib.Path(sys.argv[1])

class PrivateGitHub(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        token = self.headers.get("Authorization")
        scope = {
            None: "anonymous",
            "Bearer fixture_first": "first",
            "Bearer fixture_second": "second",
        }.get(token, "unexpected")
        event = {
            "url": self.path,
            "credential": scope,
            "agent": self.headers.get("User-Agent"),
            "accept": self.headers.get("Accept"),
        }
        with (root / "requests").open("a") as log:
            log.write(json.dumps(event) + "\n")

        response = json.loads((root / "response.json").read_text())
        self.send_response(response["status"])
        if response["status"] == 302:
            self.send_header("Location", "/unexpected-redirect")
        body = json.dumps(response["body"]).encode()
        length = response.get("length", len(body))
        self.send_header("Content-Length", str(length))
        self.end_headers()
        if length == len(body):
            self.wfile.write(body)

    def log_message(self, *_):
        pass

server = http.server.HTTPServer(("127.0.0.1", 0), PrivateGitHub)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(root / "cert.pem", root / "key.pem")
server.socket = context.wrap_socket(server.socket, server_side=True)
print(json.dumps({"port": server.server_port}), flush=True)
server.serve_forever()
"#;

struct Api {
    _child: FixtureProcess,
    _fixture: TestRun,
    root: PathBuf,
    client: Client,
}

fn openssl(root: &Path, args: &[&str]) {
    let output = Command::new("/usr/bin/openssl")
        .args(args)
        .env_clear()
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "private TLS certificate: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

impl Api {
    async fn start() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let config = root.join("certificate.cnf");
        fs::write(&config, CERTIFICATE_CONFIGURATION).unwrap();
        openssl(
            &root,
            &[
                "req",
                "-new",
                "-x509",
                "-nodes",
                "-newkey",
                "rsa:2048",
                "-days",
                "1",
                "-config",
                "certificate.cnf",
                "-extensions",
                "authority",
                "-subj",
                "/CN=Cate fixture authority",
                "-keyout",
                "ca-key.pem",
                "-out",
                "ca.pem",
            ],
        );
        openssl(
            &root,
            &[
                "req",
                "-new",
                "-nodes",
                "-newkey",
                "rsa:2048",
                "-config",
                "certificate.cnf",
                "-keyout",
                "key.pem",
                "-out",
                "server.csr",
            ],
        );
        openssl(
            &root,
            &[
                "x509",
                "-req",
                "-in",
                "server.csr",
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca-key.pem",
                "-set_serial",
                "1",
                "-days",
                "1",
                "-extfile",
                "certificate.cnf",
                "-extensions",
                "server",
                "-out",
                "cert.pem",
            ],
        );
        let script = root.join("origin.py");
        fs::write(&script, PRIVATE_HTTPS).unwrap();
        let mut child = FixtureProcess::spawn(
            Command::new("/usr/bin/python3")
                .env_clear()
                .arg("-B")
                .arg(script)
                .arg(&root)
                .current_dir(&root),
        )
        .unwrap();
        let ready = child.read_json("").await.unwrap();
        let port = u16::try_from(ready["port"].as_u64().unwrap()).unwrap();
        let certificate =
            reqwest::Certificate::from_pem(&fs::read(root.join("ca.pem")).unwrap()).unwrap();
        let client = github_client_builder()
            .add_root_certificate(certificate)
            .resolve("api.github.com", ([127, 0, 0, 1], port).into())
            .build()
            .unwrap();
        Self {
            _child: child,
            _fixture: fixture,
            root,
            client,
        }
    }

    fn set_response(&self, status: u16, body: Value, length: Option<usize>) {
        let mut response = json!({"status": status, "body": body});
        if let Some(length) = length {
            response["length"] = json!(length);
        }
        fs::write(self.root.join("response.json"), response.to_string()).unwrap();
    }

    fn requests(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("requests"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn write_private_credential(&self, path: &Path, token: &str) {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .unwrap()
            .write_all(
                json!({"repository": "Fixture/Project", "token": token})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap();
    }
}

fn lookup_body(repo: &str, number: u32, head: &str) -> Value {
    json!({
        "number": number,
        "base": { "repo": { "full_name": repo } },
        "head": { "sha": head },
    })
}

#[tokio::test]
async fn exact_github_lookup_uses_only_the_currently_injected_repository_credential() {
    let api = Api::start().await;
    let workspace = api.root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let credential_file = api.root.join("credential.json");
    api.write_private_credential(&credential_file, "fixture_first");
    let first = GitHubCredential::from_file(&credential_file, &workspace).unwrap();

    let origin = GitHubOrigin::parse_name("Fixture/Project").unwrap();
    let other = GitHubOrigin::parse_name("Fixture/Other").unwrap();
    let head = "b".repeat(40);
    api.set_response(200, lookup_body("Fixture/Project", 47, &head), None);
    let initial = response_from_client(&api.client, &origin, 47, Some(&first))
        .await
        .unwrap();
    assert_eq!(
        response_head(&origin, 47, &initial).unwrap().to_string(),
        head
    );
    api.write_private_credential(&credential_file, "fixture_second");
    let renewed = GitHubCredential::from_file(&credential_file, &workspace).unwrap();
    response_from_client(&api.client, &origin, 47, Some(&renewed))
        .await
        .unwrap();
    response_from_client(&api.client, &origin, 47, Some(&first))
        .await
        .unwrap();
    response_from_client(&api.client, &origin, 47, None)
        .await
        .unwrap();
    api.set_response(200, lookup_body("fixture/other", 47, &head), None);
    let bytes = response_from_client(&api.client, &other, 47, Some(&renewed))
        .await
        .unwrap();
    assert_eq!(response_head(&other, 47, &bytes).unwrap().to_string(), head);

    let requests = api.requests();
    assert_eq!(requests.len(), 5);
    for (event, (repo, credential)) in requests.iter().zip([
        ("project", "first"),
        ("project", "second"),
        ("project", "first"),
        ("project", "anonymous"),
        ("other", "anonymous"),
    ]) {
        assert_eq!(event["url"], format!("/repos/fixture/{repo}/pulls/47"));
        assert_eq!(event["credential"], credential);
        assert_eq!(event["agent"], "Cate-repository");
        assert_eq!(event["accept"], "application/vnd.github+json");
    }
    println!(
        "private TLS received only the explicitly selected repository credential, and lookup was anonymous after removing or changing its scope"
    );
}

#[test]
fn verified_pull_request_builds_only_a_credential_free_git_remote() {
    let head = "b".repeat(40);
    for remote in [
        "git@github.com:fixture/project.git",
        "ssh://git@github.com/fixture/project.git",
        "https://github.com/fixture/project.git",
    ] {
        let origin = GitHubOrigin::parse_remote(remote).unwrap();
        let response = lookup_body("fixture/project", 47, &head).to_string();
        let receipt =
            verify_response(&origin, 47, head_id(&head).unwrap(), response.as_bytes()).unwrap();
        assert_eq!(
            receipt.git_remote(),
            "https://github.com/fixture/project.git"
        );
    }
    for remote in [
        "https://github.com.evil.test/fixture/project",
        "javascript:alert(1)",
        "/local/project",
        "https://github.com/fixture/project?token=fixture",
        "https://fixture@github.com/fixture/project",
    ] {
        assert!(GitHubOrigin::parse_remote(remote).is_none());
    }
}

#[tokio::test]
async fn exact_github_lookup_rejects_bad_status_redirect_oversize_and_foreign_receipts() {
    let api = Api::start().await;
    let workspace = api.root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let credential_file = api.root.join("credential.json");
    api.write_private_credential(&credential_file, "fixture_first");
    let credential = GitHubCredential::from_file(&credential_file, &workspace).unwrap();
    let origin = GitHubOrigin::parse_name("Fixture/Project").unwrap();
    for (status, credential, expected) in [
        (404, Some(&credential), RpcErrorCode::Gone),
        (401, Some(&credential), RpcErrorCode::Unauthorized),
        (403, Some(&credential), RpcErrorCode::Unauthorized),
        (403, None, RpcErrorCode::Gone),
        (302, Some(&credential), RpcErrorCode::Gone),
    ] {
        api.set_response(status, json!(null), None);
        let error = response_from_client(&api.client, &origin, 47, credential)
            .await
            .unwrap_err();
        assert_eq!(error.code, expected);
    }
    assert_eq!(api.requests().len(), 5);
    assert!(
        api.requests()
            .iter()
            .all(|request| request["url"] == "/repos/fixture/project/pulls/47")
    );

    api.set_response(200, json!(null), Some(MAX_RESPONSE_BYTES + 1));
    let error = response_from_client(&api.client, &origin, 47, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::ResourceExhausted);
    let expected_head = gix::ObjectId::from_hex("b".repeat(40).as_bytes()).unwrap();
    for (returned, expected) in [
        (
            json!({"errors": [{"message": "partial result"}]}),
            RpcErrorCode::Gone,
        ),
        (
            lookup_body("Fixture/Elsewhere", 47, &"b".repeat(40)),
            RpcErrorCode::Conflict,
        ),
        (
            lookup_body("Fixture/Project", 48, &"b".repeat(40)),
            RpcErrorCode::Conflict,
        ),
        (
            lookup_body("Fixture/Project", 47, &"c".repeat(40)),
            RpcErrorCode::Conflict,
        ),
    ] {
        api.set_response(200, returned, None);
        let data = response_from_client(&api.client, &origin, 47, None)
            .await
            .unwrap();
        assert_eq!(
            verify_response(&origin, 47, expected_head, &data)
                .unwrap_err()
                .code,
            expected
        );
    }
    println!(
        "typed TLS lookup distinguished missing and unauthorized responses, refused a redirect and oversized body, and rejected invalid repository, number and immutable-head receipts"
    );
}

#[tokio::test]
async fn github_lookup_ignores_ambient_cli_tokens_and_uses_its_explicit_file() {
    // Each credential environment belongs to a private test subprocess.
    const WORKER: &str = "CATE_PHASE2_GITHUB_ENVIRONMENT_WORKER";
    if let Some(case) = std::env::var_os(WORKER) {
        assert_eq!(std::env::var("GITHUB_TOKEN").unwrap(), "fixture_fallback");
        match case.to_str().unwrap() {
            "both" => assert_eq!(std::env::var("GH_TOKEN").unwrap(), "fixture_primary"),
            "fallback" => assert!(std::env::var_os("GH_TOKEN").is_none()),
            _ => panic!("unknown private GitHub environment fixture"),
        }
        let api = Api::start().await;
        let workspace = api.root.join("workspace");
        fs::create_dir(&workspace).unwrap();
        let credential_file = api.root.join("credential.json");
        api.write_private_credential(&credential_file, "fixture_first");
        let explicit = GitHubCredential::from_file(&credential_file, &workspace).unwrap();
        let origin = GitHubOrigin::parse_name("Fixture/Project").unwrap();
        let head = "b".repeat(40);
        api.set_response(200, lookup_body("Fixture/Project", 47, &head), None);

        for credential in [None, Some(&explicit)] {
            let bytes = response_from_client(&api.client, &origin, 47, credential)
                .await
                .unwrap();
            assert_eq!(
                response_head(&origin, 47, &bytes).unwrap().to_string(),
                head
            );
        }
        let requests = api.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["credential"], "anonymous");
        assert_eq!(requests[1]["credential"], "first");
        println!("private HTTPS lookup stayed anonymous until supplied the explicit file");
        return;
    }

    for case in ["both", "fallback"] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::github_lookup_ignores_ambient_cli_tokens_and_uses_its_explicit_file"
                )
                .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
                .unwrap(),
                "--nocapture",
            ])
            .env_clear()
            .env(WORKER, case)
            .env("GITHUB_TOKEN", "fixture_fallback");
        if case == "both" {
            command.env("GH_TOKEN", "fixture_primary");
        }
        let receipt = command.output().unwrap();
        let output = String::from_utf8_lossy(&receipt.stdout);
        assert!(
            receipt.status.success()
                && output.contains(
                    "private HTTPS lookup stayed anonymous until supplied the explicit file"
                ),
            "private credential environment ({case}) failed: {output}\n{}",
            String::from_utf8_lossy(&receipt.stderr)
        );
        println!("private credential environment ({case}): zero ambient token use");
    }
}
