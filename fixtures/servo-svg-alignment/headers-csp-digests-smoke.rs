#[cfg(test)]
mod tests {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE};
    use content_security_policy::{
        CheckResult, CspList, Element, InlineCheckType, PolicyDisposition, PolicySource,
    };
    use headers::{HeaderMapExt, SecWebsocketAccept, SecWebsocketKey};
    use http::HeaderMap;
    use webdriver::error::{ErrorStatus, WebDriverError};

    #[test]
    fn websocket_handshake_matches_rfc6455() {
        let mut headers = HeaderMap::new();
        let key = SecWebsocketKey::from(*b"the sample nonce");
        headers.typed_insert(key.clone());
        headers.typed_insert(SecWebsocketAccept::from(key));
        assert_eq!(headers["sec-websocket-key"], "dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(
            headers["sec-websocket-accept"],
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn csp_allows_matching_inline_hashes_and_rejects_changed_content() {
        let source = "console.log('digest fixture');";
        let element = Element { nonce: None };
        for hash in [
            "sha256-aKptguD7tLY4guYYFK/rs6h9xH8I4lwcnKg0oJ8w3rE=",
            "sha384-PY7n8BFhEg929GY0CtudibFeGro1rKxYc9gFgqoP4GdHvz4t8pdYiGt3VHRW/TSg",
            "sha512-3vQNTkAPBpJ1k5hfNj/RPXwuNWf1tisJ/QQlaFWTVqGVpMhCqBaAuJMIS1sSqi7N8fh1Y6J/wMzPk0KyszdNXw==",
        ] {
            let policy = CspList::parse(
                &format!("script-src '{hash}'"),
                PolicySource::Header,
                PolicyDisposition::Enforce,
            );
            let (result, violations) = policy.should_elements_inline_type_behavior_be_blocked(
                &element,
                InlineCheckType::Script,
                source,
            );
            assert_eq!(result, CheckResult::Allowed, "{hash}");
            assert!(violations.is_empty(), "{hash}");
            let (result, violations) = policy.should_elements_inline_type_behavior_be_blocked(
                &element,
                InlineCheckType::Script,
                &format!("{source}\n"),
            );
            assert_eq!(result, CheckResult::Blocked, "{hash}");
            assert_eq!(violations.len(), 1, "{hash}");
        }
    }

    #[test]
    fn webdriver_preserves_base64_decode_error_conversion() {
        assert_eq!(URL_SAFE.encode([251, 255]), "-_8=");
        assert_eq!(URL_SAFE.decode("-_8=").unwrap(), [251, 255]);
        let source_error = URL_SAFE.decode("bad!").unwrap_err();
        let message = source_error.to_string();
        let driver_error = WebDriverError::from(source_error);
        assert_eq!(driver_error.error, ErrorStatus::UnknownError);
        assert_eq!(driver_error.http_status().as_u16(), 500);
        assert_eq!(driver_error.message, message);
    }
}
