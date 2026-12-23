//! What file views show, and in which order.
use cate_foundation::{DirectoryEntryKind as Kind, DirectoryOrder};
use std::{cmp::Ordering, ffi::OsStr, os::unix::ffi::OsStrExt};

/// Names that are in no listing and no search. Not a setting: with `.git` or
/// `node_modules` in view, ordinary work in a workspace is too noisy.
pub(super) const EXCLUDED_NAMES: [&[u8]; 11] = [
    b".git",
    b".DS_Store",
    b".Trash",
    b"node_modules",
    b"__pycache__",
    b".npm",
    b".cache",
    b".build",
    b".swiftpm",
    b"DerivedData",
    b"Pods",
];

/// Folders, then files, each by name.
pub(super) const TREE: DirectoryOrder = DirectoryOrder {
    shows: |name, kind| kind != Kind::Symlink && !EXCLUDED_NAMES.contains(&OsStr::as_bytes(name)),
    precedes: |(a, a_kind), (b, b_kind)| {
        (a_kind != Kind::Directory)
            .cmp(&(b_kind != Kind::Directory))
            .then_with(|| compare_names(a, b))
    },
};

/// As a person sorts names: without regard to case and accents, with signs
/// before digits and digits before letters. Equal names keep a fixed order.
fn compare_names(a: &OsStr, b: &OsStr) -> Ordering {
    let (a_text, b_text) = (a.to_string_lossy(), b.to_string_lossy());
    keys(&a_text).cmp(keys(&b_text)).then_with(|| a.cmp(b))
}

fn keys(name: &str) -> impl Iterator<Item = (usize, char)> {
    const SIGNS: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    name.chars()
        // Accents that follow their letter, as macOS stores them.
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .flat_map(char::to_lowercase)
        .map(|c| {
            if let Some(sign) = SIGNS.find(c) {
                (sign, c)
            } else if c.is_alphanumeric() {
                (SIGNS.len() + 1, without_accent(c))
            } else {
                (SIGNS.len(), c)
            }
        })
}

fn without_accent(c: char) -> char {
    match c {
        'à'..='å' => 'a',
        'ç' => 'c',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ñ' => 'n',
        'ò'..='ö' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_come_first_and_names_sort_as_a_person_expects() {
        let expected = [
            ("docs", Kind::Directory),
            ("Src", Kind::Directory),
            ("_a", Kind::File),
            (".env", Kind::File),
            ("10.txt", Kind::File),
            ("2.txt", Kind::File),
            ("Apfel", Kind::File),
            ("Äpfel", Kind::File),
            ("A\u{308}pfelb", Kind::File),
            ("banana", Kind::File),
            ("README.md", Kind::File),
            ("zebra", Kind::Other),
        ];
        let mut sorted = expected;
        sorted.reverse();
        sorted.sort_by(|a, b| (TREE.precedes)((OsStr::new(a.0), a.1), (OsStr::new(b.0), b.1)));
        assert_eq!(sorted, expected);
        for hidden in EXCLUDED_NAMES {
            assert!(!(TREE.shows)(OsStr::from_bytes(hidden), Kind::Directory));
        }
        assert!(!(TREE.shows)(OsStr::new("link"), Kind::Symlink));
        assert!((TREE.shows)(OsStr::new(".gitignore"), Kind::File));
    }
}
