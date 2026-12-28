//! Versioned hardened-runtime entitlements and passkey provisioning checks.
//!
//! The desktop and engine roles each sign with a checked-in entitlements
//! file. Apple's browser passkey entitlement is restricted: release signing
//! may add it only from a provisioning profile that approves it for the exact
//! app identifier and team and has not expired.

use crate::{Result, root};
use serde_json::{Map, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

/// Signing roles and their checked-in entitlements.
pub(super) const ROLES: [(&str, &str); 3] = [
    ("desktop", "config/entitlements/desktop.plist"),
    ("engine", "config/entitlements/engine.plist"),
    ("browser-jit", "config/entitlements/browser-jit.plist"),
];
pub(super) const PASSKEY: &str = "com.apple.developer.web-browser.public-key-credential";
const APPLICATION_IDENTIFIER: &str = "com.apple.application-identifier";
const TEAM_IDENTIFIER: &str = "com.apple.developer.team-identifier";

pub(super) fn path(role: &str) -> Result<PathBuf> {
    ROLES
        .iter()
        .find(|(name, _)| *name == role)
        .map(|(_, path)| root().join(path))
        .ok_or_else(|| format!("unknown signing role {role}").into())
}

/// Run plutil on in-memory plist bytes (profiles, signed entitlements).
fn plutil(args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
    use std::io::Write as _;
    let mut child = Command::new("/usr/bin/plutil")
        .args(args)
        .args(["-o", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("plutil has no input")?;
    // A plutil that exits early reports through its status below.
    let _ = stdin.write_all(input);
    drop(stdin);
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(format!(
            "plutil {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(output.stdout)
}

fn dictionary(bytes: &[u8]) -> Result<Map<String, Value>> {
    match serde_json::from_slice(&plutil(&["-convert", "json"], bytes)?)? {
        Value::Object(map) => Ok(map),
        _ => Err("the plist is not an entitlements dictionary".into()),
    }
}

/// One role's entitlements as JSON. Entitlements hold no dates.
pub(super) fn read(path: &Path) -> Result<Map<String, Value>> {
    dictionary(&fs::read(path)?).map_err(|error| format!("{}: {error}", path.display()).into())
}

/// The fields of a decoded provisioning profile the release checks.
#[derive(Clone, Debug)]
pub(super) struct Profile {
    pub teams: Value,
    pub entitlements: Value,
    pub expiration: Option<String>,
}

/// Read a decoded (XML) provisioning profile. Profiles hold dates, which JSON
/// cannot represent, so each field is extracted on its own.
pub(super) fn read_profile(decoded: &[u8]) -> Profile {
    let field = |key: &str, format: &str| {
        plutil(&["-extract", key, format], decoded)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    };
    let json = |key: &str| {
        field(key, "json")
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null)
    };
    Profile {
        teams: json("TeamIdentifier"),
        entitlements: json("Entitlements"),
        expiration: field("ExpirationDate", "raw").map(|text| text.trim().to_owned()),
    }
}

/// Decode a signed `.provisionprofile` into its XML plist.
pub(super) fn decode_profile(profile: &Path) -> std::result::Result<Vec<u8>, String> {
    let output = Command::new("/usr/bin/security")
        .args(["cms", "-D", "-i"])
        .arg(profile)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(output.stdout)
}

/// Seconds since the Unix epoch for a plist date (`YYYY-MM-DDTHH:MM:SSZ`).
fn plist_date(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 20
        || [4, 7].iter().any(|&i| bytes[i] != b'-')
        || bytes[10] != b'T'
        || [13, 16].iter().any(|&i| bytes[i] != b':')
        || bytes[19] != b'Z'
    {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let digits = text.get(range)?;
        digits
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| digits.parse().ok())?
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month[month as usize - 1]
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// The restricted entitlements an approved profile allows for `bundle_id`.
pub(super) fn passkey_entitlements(
    profile: &Profile,
    bundle_id: &str,
    now: i64,
) -> Result<Map<String, Value>> {
    let team = profile
        .teams
        .as_array()
        .filter(|teams| teams.len() == 1)
        .and_then(|teams| teams[0].as_str())
        .filter(|team| !team.is_empty() && team.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or("the provisioning profile must name exactly one team")?;
    let application = format!("{team}.{bundle_id}");
    let entitlements = profile
        .entitlements
        .as_object()
        .ok_or("the provisioning profile has no entitlements")?;
    if entitlements.get(PASSKEY) != Some(&Value::Bool(true)) {
        return Err(
            "the provisioning profile does not approve Apple's browser passkey entitlement".into(),
        );
    }
    if entitlements
        .get(APPLICATION_IDENTIFIER)
        .and_then(Value::as_str)
        != Some(&application)
    {
        return Err(format!("the provisioning profile does not authorize {application}").into());
    }
    if entitlements
        .get(TEAM_IDENTIFIER)
        .is_some_and(|value| value.as_str() != Some(team))
    {
        return Err("the provisioning profile names a different team".into());
    }
    let expiration = profile
        .expiration
        .as_deref()
        .and_then(plist_date)
        .ok_or("the provisioning profile has no valid expiration date")?;
    if expiration <= now {
        return Err("the provisioning profile has expired".into());
    }
    Ok(Map::from_iter([
        (PASSKEY.to_owned(), Value::Bool(true)),
        (
            APPLICATION_IDENTIFIER.to_owned(),
            Value::String(application),
        ),
        (TEAM_IDENTIFIER.to_owned(), Value::String(team.to_owned())),
    ]))
}

/// The entitlements a signed binary carries, as JSON.
pub(super) fn signed(code: &Path) -> std::result::Result<Map<String, Value>, String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["--display", "--entitlements", "-", "--xml"])
        .arg(code)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    if output.stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    dictionary(&output.stdout).map_err(|error| error.to_string())
}

/// Whether the signature enables the hardened runtime.
pub(super) fn hardened(code: &Path) -> std::result::Result<bool, String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=2"])
        .arg(code)
        .output()
        .map_err(|error| error.to_string())?;
    let description = String::from_utf8_lossy(&output.stderr);
    Ok(description.lines().any(|line| {
        line.starts_with("CodeDirectory")
            && line
                .split_once("flags=")
                .and_then(|(_, flags)| flags.split_once('('))
                .and_then(|(_, flags)| flags.split_once(')'))
                .is_some_and(|(flags, _)| flags.split(',').any(|flag| flag == "runtime"))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    fn approved() -> Profile {
        read_profile(
            &fs::read(root().join("fixtures/release/passkey-profiles/approved.plist")).unwrap(),
        )
    }

    #[test]
    fn approved_profile_yields_the_exact_team_app_and_passkey_entitlements() {
        let profile = approved();
        assert_eq!(profile.expiration.as_deref(), Some("2099-01-01T00:00:00Z"));
        let granted = passkey_entitlements(&profile, "com.cate.app.beta", now()).unwrap();
        assert_eq!(
            Value::Object(granted),
            serde_json::json!({
                PASSKEY: true,
                APPLICATION_IDENTIFIER: "TESTTEAM.com.cate.app.beta",
                TEAM_IDENTIFIER: "TESTTEAM",
            })
        );
    }

    #[test]
    fn profile_rejects_absent_mismatched_expired_and_malformed_values() {
        let expires = plist_date("2099-01-01T00:00:00Z").unwrap();
        type Mutation = fn(&mut Profile);
        let mutations: [(&str, Mutation); 12] = [
            ("passkey false", |p| p.entitlements[PASSKEY] = false.into()),
            ("passkey string", |p| {
                p.entitlements[PASSKEY] = "true".into()
            }),
            ("passkey absent", |p| {
                p.entitlements.as_object_mut().unwrap().remove(PASSKEY);
            }),
            ("other app", |p| {
                p.entitlements[APPLICATION_IDENTIFIER] = "TESTTEAM.other.app".into()
            }),
            ("app absent", |p| {
                p.entitlements
                    .as_object_mut()
                    .unwrap()
                    .remove(APPLICATION_IDENTIFIER);
            }),
            ("other team", |p| {
                p.entitlements[TEAM_IDENTIFIER] = "OTHER".into()
            }),
            ("no team", |p| p.teams = serde_json::json!([])),
            ("two teams", |p| {
                p.teams = serde_json::json!(["TESTTEAM", "OTHER"])
            }),
            ("expired", |p| {
                p.expiration = Some("2020-01-01T00:00:00Z".into())
            }),
            ("invalid date", |p| p.expiration = Some("invalid".into())),
            ("impossible date", |p| {
                p.expiration = Some("2099-02-30T00:00:00Z".into())
            }),
            ("no expiration", |p| p.expiration = None),
        ];
        let base = approved();
        assert!(passkey_entitlements(&base, "com.cate.app.beta", expires - 1).is_ok());
        assert!(passkey_entitlements(&base, "com.cate.app.beta", expires).is_err());
        assert!(passkey_entitlements(&base, "com.cate.dev", 0).is_err());
        for (name, mutate) in mutations {
            let mut profile = base.clone();
            mutate(&mut profile);
            assert!(
                passkey_entitlements(&profile, "com.cate.app.beta", now()).is_err(),
                "{name}"
            );
        }
        // Bytes that are not a plist yield no usable fields.
        let unreadable = read_profile(b"not a plist");
        assert!(unreadable.teams.is_null() && unreadable.expiration.is_none());
        assert!(passkey_entitlements(&unreadable, "com.cate.app.beta", 0).is_err());
        assert!(
            decode_profile(&root().join("fixtures/release/passkey-profiles/approved.plist"))
                .is_err()
        );
    }

    #[test]
    fn plist_dates_convert_to_unix_seconds() {
        assert_eq!(plist_date("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(plist_date("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(plist_date("2024-02-29T12:30:15Z"), Some(1_709_209_815));
        for invalid in [
            "2023-02-29T00:00:00Z",
            "2024-13-01T00:00:00Z",
            "2024-01-01 00:00:00Z",
            "2024-01-01T00:00:00",
        ] {
            assert_eq!(plist_date(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn every_role_ships_entitlements_codesign_accepts_with_hardened_runtime() {
        let fixture = TestRun::new().unwrap();
        for (role, relative) in ROLES {
            let tracked = Command::new("git")
                .args(["ls-files", "--error-unmatch", relative])
                .current_dir(root())
                .output()
                .unwrap();
            assert!(tracked.status.success(), "{relative} is not tracked");
            let entitlements = path(role).unwrap();
            assert!(
                !read(&entitlements)
                    .unwrap()
                    .contains_key("com.apple.security.get-task-allow"),
                "{role}"
            );
            let binary = fixture.root().join(role);
            fs::copy("/usr/bin/true", &binary).unwrap();
            crate::run(
                Command::new("/usr/bin/codesign")
                    .args([
                        "--force",
                        "--timestamp=none",
                        "--options",
                        "runtime",
                        "--sign",
                        "-",
                    ])
                    .arg("--entitlements")
                    .arg(&entitlements)
                    .arg(&binary),
            )
            .unwrap();
            crate::run(
                Command::new("/usr/bin/codesign")
                    .args(["--verify", "--strict"])
                    .arg(&binary),
            )
            .unwrap();
            assert!(hardened(&binary).unwrap(), "{role}");
            assert_eq!(signed(&binary).unwrap(), read(&entitlements).unwrap());
        }
    }
}
