use cate_protocol::{
    MethodScope, RpcMethod,
    file_rpc::{FileHandoff, FilePath, HandoffFileReadRequest, ReadHandoff},
};
use serde_json::json;

#[test]
fn workspace_file_handoff_preserves_native_paths_and_exact_authority_on_the_wire() {
    let mut windows_path: Vec<_> = "src/ünïcode #?%".encode_utf16().collect();
    windows_path.push(0xd800);
    for path in [
        FilePath::Utf8("src/a b#?%.ts".into()),
        FilePath::UnixBytes(b"src/a\xff.md".to_vec()),
        FilePath::WindowsUtf16(windows_path),
    ] {
        let request = HandoffFileReadRequest {
            read: 1,
            proof: FileHandoff {
                path,
                directory: [41, 12],
                file: [41, 15],
            },
            max_bytes: 4096,
        };
        assert!(request.valid());
        assert_eq!(
            ReadHandoff::decode_params(serde_json::to_value(&request).unwrap()).unwrap(),
            request
        );
    }
    assert_eq!(ReadHandoff::SPEC.scope, MethodScope::Workspace);
}

#[test]
fn workspace_file_handoff_requires_a_relative_path_and_observed_identities() {
    let valid = json!({
        "read": 1,
        "proof": {
            "path": {"encoding": "utf8", "path": "src/a.ts"},
            "directory": [41, 12],
            "file": [41, 15],
        },
        "maxBytes": 4096,
    });
    assert!(ReadHandoff::decode_params(valid.clone()).unwrap().valid());

    for path in ["", "/src/a.ts", "src/../other", "src//a.ts"] {
        let mut invalid = valid.clone();
        invalid["proof"]["path"]["path"] = json!(path);
        assert!(!ReadHandoff::decode_params(invalid).unwrap().valid());
    }

    for identity in ["directory", "file"] {
        let mut missing = valid.clone();
        missing["proof"].as_object_mut().unwrap().remove(identity);
        assert!(ReadHandoff::decode_params(missing).is_err());

        let mut zero = valid.clone();
        zero["proof"][identity][1] = json!(0);
        assert!(!ReadHandoff::decode_params(zero).unwrap().valid());
    }
}
