#![cfg(test)]

use fontconfig_parser::{Alias, ConfigPart, DirData, Error, FontConfig, parse_config_parts};
use std::{fs, path::PathBuf};

#[test]
fn preserves_dtd_text_and_alias_preference_order() {
    let parts = parse_config_parts(
        r#"<?xml version="1.0"?>
<!DOCTYPE fontconfig [
  <!ENTITY first "Café &amp; Sans">
]>
<fontconfig>
  <alias>
    <family>sans-serif</family>
    <prefer><family>&first;</family><family>Fallback</family></prefer>
    <accept><family>Accepted</family></accept>
    <default><family>Default</family></default>
  </alias>
</fontconfig>"#,
    )
    .unwrap();
    assert_eq!(
        parts,
        [ConfigPart::Alias(Alias {
            alias: "sans-serif".into(),
            prefer: vec!["Café & Sans".into(), "Fallback".into()],
            accept: vec!["Accepted".into()],
            default: vec!["Default".into()],
        })]
    );
}

#[test]
fn preserves_include_order_dir_reset_and_salts() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("config");
    let includes = root.join("conf.d");
    fs::create_dir_all(&includes).unwrap();
    fs::write(
        root.join("fonts.conf"),
        r#"<fontconfig>
  <dir prefix="relative">before</dir>
  <include prefix="relative" ignore_missing="yes">missing.conf</include>
  <include prefix="relative">conf.d</include>
</fontconfig>"#,
    )
    .unwrap();
    fs::write(
        includes.join("20-extra.conf"),
        r#"<fontconfig><dir prefix="relative" salt="later">extra</dir></fontconfig>"#,
    )
    .unwrap();
    fs::write(
        includes.join("10-reset.conf"),
        r#"<fontconfig><reset-dirs/><dir prefix="relative">primary</dir></fontconfig>"#,
    )
    .unwrap();
    let main = root.join("fonts.conf");
    let mut config = FontConfig::default();
    config.merge_config(&main).unwrap();
    config.merge_config(&main).unwrap();
    assert_eq!(
        config.dirs,
        [
            DirData {
                path: includes.join("primary"),
                salt: String::new(),
            },
            DirData {
                path: includes.join("extra"),
                salt: "later".into(),
            },
        ]
    );
    assert_eq!(config.config_files.len(), 3);
}

#[test]
fn rejects_malformed_xml_and_unresolved_entities() {
    assert!(matches!(
        parse_config_parts("<fontconfig><dir>mismatched</fontconfig>"),
        Err(Error::Xml(_))
    ));
    assert!(matches!(
        parse_config_parts("<fontconfig><dir>&unresolved;</dir></fontconfig>"),
        Err(Error::Xml(_))
    ));
}
