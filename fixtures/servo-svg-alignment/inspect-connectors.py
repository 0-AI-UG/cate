"""Verify the HTTP and WebSocket connection paths in published Servo 0.8.0."""

import argparse
from io import BytesIO
import json
from pathlib import Path
import re
import tarfile
import tomllib

from review import CONSUMERS, SERVO_REVISION, pinned_bytes

SERVO_SHA256 = "58a502704ce2fee976f20ee6192c575a3a77dfe844431f83cd4946da6e524985"
VERSION = "0.8.0"


def inspect(path, name, upstream_path, checksum, witnesses):
    prefix = f"{name}-{VERSION}"
    with tarfile.open(fileobj=BytesIO(pinned_bytes(path, checksum)), mode="r:gz") as archive:
        def read(member):
            return archive.extractfile(f"{prefix}/{member}").read().decode()

        vcs = json.loads(read(".cargo_vcs_info.json"))
        if vcs["git"]["sha1"] != SERVO_REVISION or vcs["path_in_vcs"] != upstream_path:
            raise SystemExit(f"Unexpected upstream source identity for {prefix}")
        package = tomllib.loads(read("Cargo.toml"))["package"]
        if (package["name"], package["version"], package["license"]) != (name, VERSION, "MPL-2.0"):
            raise SystemExit(f"Unexpected manifest identity for {prefix}")

        locations = {}
        for member, checks in witnesses.items():
            lines = read(member).splitlines()
            for label, marker in checks.items():
                matches = [number for number, line in enumerate(lines, 1) if marker in line]
                if len(matches) != 1:
                    raise SystemExit(f"Expected one source witness for {label} in {prefix}/{member}")
                locations[label] = f"{upstream_path}/{member}:{matches[0]}"

        result = {
            "url": f"https://static.crates.io/crates/{name}/{prefix}.crate",
            "sha256": checksum,
            "license": package["license"],
            "source_locations": locations,
        }
        if name == "servo":
            builder = read("servo.rs").split("impl ServoBuilder {\n", 1)[1].split("\n}", 1)[0]
            methods = re.findall(r"^    pub fn (\w+)\(", builder, re.MULTILINE)
            if methods != ["build", "opts", "preferences", "event_loop_waker", "protocol_registry"]:
                raise SystemExit("Unexpected ServoBuilder public methods")
            result["servo_builder_methods"] = methods
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--servo", type=Path, required=True, help="Published servo-0.8.0.crate")
    parser.add_argument("--net", type=Path, required=True, help="Published servo-net-0.8.0.crate")
    args = parser.parse_args()
    servo = inspect(args.servo, "servo", "components/servo", SERVO_SHA256, {
        "servo.rs": {"resource_threads": "new_resource_threads("},
        "webview_delegate.rs": {"intercept_response": "pub fn intercept(mut self, response:"},
    })
    net = inspect(args.net, "servo-net", *CONSUMERS["servo-net"], {
        "connector.rs": {
            "default_http_socket_connector": "let mut inner = HyperHttpConnector::new();",
            "http_proxy_preference": "pref!(network_http_proxy_uri)",
            "https_proxy_preference": "pref!(network_https_proxy_uri)",
            "no_proxy_preference": "pref!(network_http_no_proxy)",
            "http_client_proxy_wrapper": ".wrap_connector(ProxyConnector::new())",
        },
        "websocket_loader.rs": {
            "websocket_socket": "let try_socket = TcpStream::connect(",
            "websocket_original_url": "let mut original_url = client.original_url();",
            "websocket_tls": "client_async_tls_with_connector_and_config(builder, socket,",
        },
    })
    print(json.dumps({
        "scope": "Static review of pinned published sources",
        "servo_revision": SERVO_REVISION,
        "servo": servo,
        "servo_net": net,
    }, indent=2))


if __name__ == "__main__":
    main()
