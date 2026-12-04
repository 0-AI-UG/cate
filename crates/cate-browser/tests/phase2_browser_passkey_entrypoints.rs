#![cfg(target_os = "macos")]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

const PAGE_WITNESS: &str = r#"
from pathlib import Path
import sys
import tempfile

root, candidate, compatibility, probe = sys.argv[1:]
sys.path.insert(0, str(Path(root) / "fixtures/browser-surface/launch"))
import connector as pages
import run

media, document = pages.ROUTES[b"/first"]
capabilities = b"""
<script>
const response = window.AuthenticatorAttestationResponse?.prototype ?? {};
const assertion = window.AuthenticatorAssertionResponse?.prototype ?? {};
const credential = window.PublicKeyCredential?.prototype ?? {};
const present = [
    window.isSecureContext === true,
    typeof navigator.credentials?.get === "function",
    typeof window.PublicKeyCredential?.isConditionalMediationAvailable === "function",
    typeof navigator.credentials?.create === "function",
    typeof window.PublicKeyCredential === "function",
    "attestationObject" in response,
    typeof response.getAuthenticatorData === "function",
    typeof response.getPublicKey === "function",
    typeof response.getPublicKeyAlgorithm === "function",
    ["authenticatorData", "signature", "userHandle"].every(field => field in assertion),
    ["rawId", "authenticatorAttachment"].every(field => field in credential) &&
        typeof credential.toJSON === "function",
];
fetch("/credential-witness-" + present.map(Number).join(""));
</script>
"""
abortion = b"""
<script>
async function observeSiteAbort() {
    if (!window.isSecureContext) return "insecure";
    if (!navigator.credentials?.get || typeof window.PublicKeyCredential !== "function") return "unsupported";
    const controller = new AbortController();
    const request = navigator.credentials.get({
        publicKey: {
            challenge: new Uint8Array(32).fill(17),
            allowCredentials: [{type: "public-key", id: new Uint8Array(32).fill(29)}],
            timeout: 1000
        },
        signal: controller.signal
    });
    controller.abort();
    return await Promise.race([
        request.then(
            () => "resolved",
            error => error.name === "AbortError" ? "AbortError" : "other-error"
        ),
        new Promise(resolve => setTimeout(() => resolve("pending"), 1000))
    ]);
}
observeSiteAbort().then(result => fetch("/credential-witness-" + result));
</script>
"""
if probe == "site-abort":
    pages.ROUTES[b"/first"] = (media, document + abortion)
    witnesses = [f"/credential-witness-{result}".encode() for result in
                 ("insecure", "unsupported", "resolved", "AbortError", "other-error", "pending")]
else:
    pages.ROUTES[b"/first"] = (media, document + capabilities)
    witnesses = [f"/credential-witness-{bits:011b}".encode() for bits in range(2048)]
for route in witnesses:
    pages.ROUTES[route] = (b"text/plain", b"fixture received")

target = Path(root) / "target/browser-surface"
target.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(prefix="credential-entrypoints.", dir=target) as private:
    with pages.connector() as fixture:
        original_check = fixture.check_pages

        def check_pages(reloaded):
            with fixture.lock:
                observed = [route for route in witnesses if fixture.requests.pop(route, 0)]
                if len(observed) != 1:
                    raise RuntimeError(f"expected one page credential capability result, got {observed}")
                for route in witnesses:
                    del fixture.routes[route]
            original_check(reloaded)
            print("Browser credential witness: " + observed[0].decode().removeprefix("/credential-witness-"))

        fixture.check_pages = check_pages
        run.build_and_run(
            Path(private), Path(candidate), False, fixture, True, True, None, None,
            int(compatibility),
        )
"#;

#[derive(Debug)]
struct Capabilities {
    get: bool,
    conditional_mediation: bool,
    create: bool,
    public_key_credential: bool,
    attestation_object: bool,
    authenticator_data: bool,
    spki: bool,
    algorithm: bool,
    assertion_bytes: bool,
    assertion_credential: bool,
}

fn credential_witness(probe: &str) -> String {
    // The existing fixture launches the audited browser host with a fresh private
    // profile and reports only a status from a localhost document. The abort
    // case uses a synthetic credential ID and aborts in the same JavaScript task.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let host = root.join(format!(
        "target/servo-dev-stage-v{BOOTSTRAP_VERSION}/cate-browser-host"
    ));
    assert!(
        host.is_file(),
        "the audited Servo development stage is required"
    );
    let output = Command::new("python3")
        .args(["-I", "-B", "-c", PAGE_WITNESS])
        .arg(root)
        .arg(&host)
        .arg(BOOTSTRAP_VERSION.to_string())
        .arg(probe)
        .current_dir(root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "native fixture failed: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("Browser credential witness: "))
        .expect("the routed page must publish its credential API result")
        .to_owned()
}

fn capabilities() -> Capabilities {
    let observed = credential_witness("capabilities");
    let bits: Vec<bool> = observed
        .bytes()
        .map(|symbol| match symbol {
            b'0' => false,
            b'1' => true,
            _ => panic!("malformed Browser credential capability result {observed:?}"),
        })
        .collect();
    let [
        secure,
        get,
        conditional_mediation,
        create,
        public_key_credential,
        attestation_object,
        authenticator_data,
        spki,
        algorithm,
        assertion_bytes,
        assertion_credential,
    ] = bits.as_slice()
    else {
        panic!("incomplete Browser credential capability result {observed:?}");
    };
    assert_eq!(
        *secure, true,
        "the routed localhost page must be a secure context"
    );
    let capabilities = Capabilities {
        get: *get,
        conditional_mediation: *conditional_mediation,
        create: *create,
        public_key_credential: *public_key_credential,
        attestation_object: *attestation_object,
        authenticator_data: *authenticator_data,
        spki: *spki,
        algorithm: *algorithm,
        assertion_bytes: *assertion_bytes,
        assertion_credential: *assertion_credential,
    };
    println!("Secure native Browser WebAuthn boundary: {capabilities:?}");
    capabilities
}

#[test]
#[ignore = "gap: browser-page-credentials-api"]
fn the_routed_browser_page_exposes_credential_get_and_conditional_mediation_entrypoints() {
    let observed = capabilities();
    assert_eq!(
        (observed.get, observed.conditional_mediation),
        (true, true),
        "secure page API presence for (navigator.credentials.get, conditional mediation query)"
    );
}

#[test]
#[ignore = "gap: browser-page-passkey-attestation-entrypoint"]
fn secure_browser_exposes_attestation_bytes_and_public_key_projection() {
    let observed = capabilities();
    assert_eq!(
        [
            observed.create,
            observed.attestation_object,
            observed.authenticator_data,
            observed.spki,
            observed.algorithm,
        ],
        [true; 5],
        "secure page capability presence for (registration, raw attestation, authenticator data, SPKI, COSE algorithm)"
    );
}

#[test]
#[ignore = "gap: browser-page-passkey-policy-entrypoint"]
fn secure_browser_exposes_public_key_request_entrypoints_for_relying_party_policy() {
    let observed = capabilities();
    assert_eq!(
        (
            observed.public_key_credential,
            observed.create,
            observed.get
        ),
        (true, true, true),
        "secure page capability presence for (public-key credential, registration, assertion)"
    );
}

#[test]
#[ignore = "gap: browser-page-passkey-assertion-projection"]
fn secure_browser_exposes_assertion_bytes_user_handle_and_platform_attachment() {
    let observed = capabilities();
    assert_eq!(
        (observed.assertion_bytes, observed.assertion_credential),
        (true, true),
        "secure page must expose assertion bytes and user handle, plus credential ID, attachment and JSON"
    );
}

#[test]
#[ignore = "gap: browser-site-abort-cancels-passkey-request"]
fn secure_routed_page_rejects_an_aborted_public_key_request_with_abort_error() {
    let observed = credential_witness("site-abort");
    assert_eq!(
        observed, "AbortError",
        "the secure page must start the synthetic public-key request and reject it when its own signal is aborted"
    );
}
