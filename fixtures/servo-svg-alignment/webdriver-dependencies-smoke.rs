#[cfg(test)]
mod tests {
    use serde_json::{json, to_value};
    use std::{error::Error, io};
    use webdriver::command::AddCookieParameters;
    use webdriver::common::{Cookie, Date};
    use webdriver::error::{ErrorStatus, WebDriverError};
    use webdriver::response::{CookieResponse, WebDriverResponse};

    #[test]
    fn cookie_wire_fields_preserve_flags_and_optional_metadata() {
        let body = json!({
            "name": "example",
            "value": "value",
            "path": "/test",
            "domain": "fixture.test",
            "secure": true,
            "httpOnly": false,
            "expiry": 1234,
            "sameSite": "Strict",
        });
        let requested: AddCookieParameters =
            serde_json::from_value(json!({"cookie": body.clone()})).unwrap();
        let cookie = Cookie {
            name: requested.name,
            value: requested.value,
            path: requested.path,
            domain: requested.domain,
            secure: requested.secure,
            http_only: requested.httpOnly,
            expiry: requested.expiry,
            same_site: requested.sameSite,
        };
        assert_eq!(cookie.expiry, Some(Date(1234)));
        assert_eq!(
            to_value(WebDriverResponse::Cookie(CookieResponse(cookie))).unwrap(),
            json!({"value": body}),
        );
        let requested: AddCookieParameters =
            serde_json::from_value(json!({"cookie": {"name": "example", "value": "value"}}))
                .unwrap();
        assert!(!requested.secure && !requested.httpOnly);
        assert_eq!(requested.expiry, None);
        assert_eq!(requested.sameSite, None);
    }

    #[test]
    fn error_display_http_status_and_wire_fields_agree() {
        let error = WebDriverError::new(ErrorStatus::NoSuchCookie, "missing fixture cookie");
        assert_eq!(error.to_string(), "no such cookie");
        assert_eq!(error.http_status().as_u16(), 404);
        assert!(error.source().is_none());
        assert_eq!(
            to_value(error).unwrap(),
            json!({"value": {
                "error": "no such cookie",
                "message": "missing fixture cookie",
                "stacktrace": "",
            }}),
        );
        let converted = WebDriverError::from(io::Error::other("fixture read failed"));
        assert_eq!(converted.to_string(), "unknown error");
        assert_eq!(converted.http_status().as_u16(), 500);
        assert_eq!(converted.message, "fixture read failed");
    }
}
