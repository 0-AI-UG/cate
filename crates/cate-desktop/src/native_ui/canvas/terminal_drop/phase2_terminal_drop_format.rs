use super::{TerminalInput, terminal_paste};
use cate_client::encode_terminal_input;
use cate_protocol::terminal_screen::modes;
use std::path::PathBuf;

fn encoded_drop(paths: &[&str], flags: u32) -> Vec<u8> {
    let paths = paths.iter().map(PathBuf::from).collect::<Vec<_>>();
    let input = terminal_paste(&paths)
        .and_then(TerminalInput::paste_text)
        .unwrap();
    encode_terminal_input(flags, input.as_event()).unwrap()
}

#[test]
fn a_plain_path_and_an_apostrophe_take_the_exact_terminal_paste_route() {
    assert_eq!(encoded_drop(&["/repo/src/a.ts"], 0), b"/repo/src/a.ts");
    assert_eq!(encoded_drop(&["/repo/it's.ts"], 0), b"'/repo/it'\\''s.ts'");
    assert_eq!(
        encoded_drop(&["/repo/it's.ts"], modes::BRACKETED_PASTE),
        b"\x1b[200~'/repo/it'\\''s.ts'\x1b[201~"
    );
}

#[test]
fn a_preformatted_line_reference_survives_the_native_terminal_paste_codec() {
    assert_eq!(
        encoded_drop(&["/repo/src/a.ts:42"], 0),
        b"/repo/src/a.ts:42"
    );
}

#[test]
fn multiple_dropped_paths_preserve_order_and_use_one_space_between_words() {
    let paths = ["/a.ts", "/b.ts:3"];
    assert_eq!(encoded_drop(&paths, 0), b"/a.ts /b.ts:3");
    assert_eq!(
        encoded_drop(&paths, modes::BRACKETED_PASTE),
        b"\x1b[200~/a.ts /b.ts:3\x1b[201~"
    );
    assert_eq!(
        encoded_drop(&["/third", "/first", "/second"], 0),
        b"/third /first /second"
    );
}

#[test]
fn shell_metacharacters_and_spaces_keep_the_entire_path_in_one_quoted_word() {
    assert_eq!(
        encoded_drop(&["/repo/my file.ts:7"], 0),
        b"'/repo/my file.ts:7'"
    );
    assert_eq!(
        encoded_drop(&["/repo/[notes] $draft.ts"], 0),
        b"'/repo/[notes] $draft.ts'"
    );
    assert_eq!(
        encoded_drop(
            &["/repo/my file.ts:7", "/repo/next.ts"],
            modes::BRACKETED_PASTE
        ),
        b"\x1b[200~'/repo/my file.ts:7' /repo/next.ts\x1b[201~"
    );
}
