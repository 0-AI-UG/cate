use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

#[test]
fn a_link_out_of_the_checkout_is_copied_and_no_link_leads_the_copy_away() {
    let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
    let base = run.root().canonicalize().unwrap();
    let checkout = base.join("checkout");
    fs::create_dir(&checkout).unwrap();
    fs::write(checkout.join("own.md"), "own").unwrap();
    fs::write(base.join("outside.md"), "outside").unwrap();
    symlink(base.join("outside.md"), checkout.join("link.md")).unwrap();
    let open = |file: PathBuf| openable_path(&file, std::slice::from_ref(&checkout));
    let temporary = checkout.join(".cate/tmp");

    assert_eq!(
        Path::new(&open(checkout.join("own.md")).unwrap()),
        checkout.join("own.md")
    );
    let copy = PathBuf::from(open(checkout.join("link.md")).unwrap());
    assert_eq!(copy.parent(), Some(temporary.as_path()));
    assert_eq!(fs::read(&copy).unwrap(), b"outside");
    assert_eq!(
        fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::read_to_string(temporary.join(".gitignore")).unwrap(),
        "*\n"
    );
    assert_eq!(
        open(base.join("outside.md"))
            .map(|path| fs::read(path).unwrap())
            .unwrap(),
        b"outside"
    );
    assert_eq!(
        open(base.join("gone.md")).unwrap_err().message,
        "gone.md is no longer there."
    );

    // A cloned repository may bring a link where the copies go.
    fs::remove_dir_all(checkout.join(".cate")).unwrap();
    let elsewhere = base.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    for link in [".cate", ".cate/tmp"] {
        if link == ".cate/tmp" {
            fs::create_dir(checkout.join(".cate")).unwrap();
        }
        symlink(&elsewhere, checkout.join(link)).unwrap();
        assert!(open(base.join("outside.md")).is_err());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        fs::remove_file(checkout.join(link)).unwrap();
    }
}
