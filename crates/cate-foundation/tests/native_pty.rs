#![cfg(unix)]
use cate_foundation::{NativePty, NativePtySize};
use cate_test_support::TestRun;
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path};

#[test]
fn explicit_pty_exec_failures_reach_the_parent_without_publishing_a_child() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let denied = fixture.root().join("not-executable");
    fs::write(&denied, b"not a program").unwrap();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o600)).unwrap();
    for program in [fixture.root().join("absent-program"), denied] {
        let spawned = NativePty::spawn(
            &program,
            &[],
            &BTreeMap::new(),
            fixture.root(),
            NativePtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
        );
        if let Ok((pty, mut child)) = spawned {
            drop(pty);
            let _ = child.kill();
            child.wait().unwrap();
            panic!("exec failure was reported as a successful PTY spawn");
        }
    }
}

#[test]
fn explicit_pty_uses_the_open_directory_after_its_path_is_replaced() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let checkout = fixture.root().join("checkout");
    fs::create_dir(&checkout).unwrap();
    fs::write(checkout.join("identity"), b"opened checkout\n").unwrap();
    let directory = fs::File::open(&checkout).unwrap();
    fs::rename(&checkout, fixture.root().join("moved")).unwrap();
    fs::create_dir(&checkout).unwrap();
    fs::write(checkout.join("identity"), b"replacement checkout\n").unwrap();

    let witness = fixture.root().join("observed-identity");
    let (_pty, mut child) = NativePty::spawn_with_directory(
        Path::new("/bin/cp"),
        &["identity".into(), witness.to_str().unwrap().into()],
        &BTreeMap::new(),
        &checkout,
        NativePtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        },
        Some(directory),
    )
    .unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(fs::read(witness).unwrap(), b"opened checkout\n");
}
