#![cfg(target_os = "macos")]

use cate_protocol::browser_host::BOOTSTRAP_VERSION;
use std::{path::Path, process::Command};

const PAGE_WITNESS: &str = r#"
from pathlib import Path
import sys
import tempfile

root, candidate, compatibility = sys.argv[1:]
sys.path.insert(0, str(Path(root) / "fixtures/browser-surface/launch"))
import connector as pages
import run

media, document = pages.ROUTES[b"/first"]
pages.ROUTES[b"/first"] = (media, document + b"""
<script>
const secure = window.isSecureContext === true;
const credentials = typeof navigator.credentials?.get === "function";
const conditional = typeof window.PublicKeyCredential?.isConditionalMediationAvailable === "function";
fetch("/credential-witness-" + Number(secure) + Number(credentials) + Number(conditional));
</script>
""")
witnesses = [f"/credential-witness-{bits:03b}".encode() for bits in range(8)]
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
            print("Browser credential entrypoints: " + observed[0].decode().rsplit("-", 1)[1])

        fixture.check_pages = check_pages
        run.build_and_run(
            Path(private), Path(candidate), False, fixture, True, True, None, None,
            int(compatibility),
        )
"#;

#[test]
#[ignore = "gap: browser-page-credentials-api"]
fn the_routed_browser_page_exposes_credential_get_and_conditional_mediation_entrypoints() {
    // The existing fixture launches the audited browser host with a fresh private
    // profile and reports capability presence from a localhost document. It
    // does not request, save, or read any credential.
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
        .args(["-B", "-c", PAGE_WITNESS])
        .arg(root)
        .arg(&host)
        .arg(BOOTSTRAP_VERSION.to_string())
        .current_dir(root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "native fixture failed: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let observed = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Browser credential entrypoints: "))
        .expect("the routed page must publish its credential API capability result");
    let [secure, credentials, conditional] = observed.as_bytes() else {
        panic!("malformed Browser credential capability result {observed:?}");
    };
    assert_eq!(
        *secure, b'1',
        "the routed localhost page must be a secure context"
    );
    assert_eq!(
        (*credentials == b'1', *conditional == b'1'),
        (true, true),
        "secure page API presence for (navigator.credentials.get, conditional mediation query)"
    );
}
