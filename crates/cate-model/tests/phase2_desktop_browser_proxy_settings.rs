use cate_model::settings::SettingsTable;
use serde_json::json;

const KEY: &str = "browserProxyUrl";

#[test]
fn browser_proxy_setting_defaults_to_blank_and_is_owned_by_the_device() {
    let device = SettingsTable::device();
    assert_eq!(device.default_value(KEY), Some(json!("")));
    assert_eq!(device.normalize(&json!({}))[KEY], "");
    assert_eq!(device.normalize(&json!({(KEY): false}))[KEY], "");
    assert!(!SettingsTable::workspace().has(KEY));
}

#[test]
fn device_browser_proxy_setting_preserves_fixed_bypass_and_pac_spellings() {
    let device = SettingsTable::device();
    for raw in [
        "socks5://127.0.0.1:1080;bypass=*.internal,10.0.0.0/8",
        "http=127.0.0.1:1080;https=127.0.0.1:8443",
        "http://127.0.0.1:8080/config.pac",
        "http://127.0.0.1:8080/config.pac?v=2",
        "pac+http://127.0.0.1:8080/config",
    ] {
        assert_eq!(device.normalize(&json!({(KEY): raw}))[KEY], raw);
    }
}
