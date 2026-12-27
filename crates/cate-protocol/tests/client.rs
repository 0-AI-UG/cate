use cate_protocol::{ClientDeclaration, ClientFeature, Message, VersionInfo};

#[test]
fn declarations_preserve_identity_and_filter_unknown_features_without_platform_inference() {
    let declaration = ClientDeclaration {
        kind: Default::default(),
        public_key: vec![1, 2, 3],
        name: "Fixture client".into(),
        features: vec![
            "canvas".into(),
            "futureFeature".into(),
            "".into(),
            "pageDriver".into(),
            "canvas".into(),
        ],
    };
    assert!(declaration.valid());
    assert_eq!(
        declaration.supported_features(),
        [ClientFeature::Canvas, ClientFeature::PageDriver].into()
    );
    let hello = Message::Hello {
        version: cate_protocol::HelloInfo {
            version: VersionInfo::default(),
            client: Some(declaration),
            bulk: None,

            caller: None,
            tunnel: None,
            workspace: None,
            refused: None,
        },
    };
    assert_eq!(
        serde_json::from_slice::<Message>(&serde_json::to_vec(&hello).unwrap()).unwrap(),
        hello
    );
    let legacy = serde_json::json!({"type":"hello", "version":VersionInfo::default()});
    assert!(matches!(
        serde_json::from_value::<Message>(legacy).unwrap(),
        Message::Hello {
            version: cate_protocol::HelloInfo { client: None, .. }
        }
    ));
}

#[test]
fn declaration_limits_bound_untrusted_identity_names_and_feature_lists() {
    let valid = ClientDeclaration {
        kind: Default::default(),
        public_key: vec![1],
        name: "client".into(),
        features: vec![],
    };
    for invalid in [
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![],
            ..valid.clone()
        },
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![1; 4097],
            ..valid.clone()
        },
        ClientDeclaration {
            name: "a".repeat(129),
            ..valid.clone()
        },
        ClientDeclaration {
            name: "bad\nname".into(),
            ..valid.clone()
        },
        ClientDeclaration {
            kind: Default::default(),
            features: vec!["canvas".into(); 65],
            ..valid.clone()
        },
        ClientDeclaration {
            kind: Default::default(),
            features: vec!["a".repeat(65)],
            ..valid.clone()
        },
    ] {
        assert!(!invalid.valid());
    }
}

#[test]
fn declared_hello_keeps_the_legacy_version_recovery_envelope_readable() {
    #[derive(serde::Deserialize)]
    #[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
    enum LegacyMessage {
        Hello { version: VersionInfo },
    }
    let frame = Message::Hello {
        version: cate_protocol::HelloInfo {
            version: VersionInfo::default(),
            client: Some(ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "fixture".into(),
                features: vec![],
            }),
            bulk: Some(Box::new(cate_protocol::BulkHandle {
                ticket: cate_protocol::BulkTicket::from_bytes([211; 16]),
                descriptor: cate_protocol::BulkDescriptor {
                    id: 7,
                    length: 0,
                    sha256: [0; 32],
                },
            })),

            caller: None,
            tunnel: None,
            workspace: None,
            refused: None,
        },
    };
    let bytes = serde_json::to_vec(&frame).unwrap();
    let LegacyMessage::Hello { version } = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(version, VersionInfo::default());
    let legacy = serde_json::json!({"type":"hello", "version":{"product":"legacy-native", "compatibility":1,"protocol":"cate-native"}});
    let Message::Hello { version } = serde_json::from_value::<Message>(legacy).unwrap() else {
        panic!("expected hello")
    };
    assert_eq!(
        VersionInfo::default().compatibility_with(&version.version),
        Some(cate_protocol::Compatibility::RecoveryOnly)
    );
    assert!(version.client.is_none());
}
