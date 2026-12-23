//! `cate terminal type` and `cate terminal press`: what they send. The bytes
//! go to whatever runs in the terminal: a program in the foreground receives
//! them, not the shell.
use crate::api;
use clap::{Arg, Command};

const WORDS: &str = "words";

pub fn arguments(command: Command, arguments: api::ApiArguments) -> Command {
    let words = Arg::new(WORDS).num_args(1..).required(true);
    command
        .arg(match arguments {
            api::ApiArguments::TerminalPress => {
                words.value_name("KEY").help("Key names, pressed in order")
            }
            _ => words.value_name("TEXT").help("Text to type (no Enter)"),
        })
        .arg(
            Arg::new(api::TARGET_ARG)
                .long(api::TARGET_ARG)
                .value_name("PANEL")
                .help("Terminal panel (default: the selected one)"),
        )
}

pub fn bytes(args: &clap::ArgMatches, arguments: api::ApiArguments) -> Result<Vec<u8>, String> {
    let words: Vec<_> = args
        .get_many::<String>(WORDS)
        .expect("required words")
        .map(String::as_str)
        .collect();
    let words = words.join(" ");
    if arguments == api::ApiArguments::TerminalPress {
        key_bytes(&words)
    } else {
        Ok(words.into_bytes())
    }
}

/// Key names separated by white space, as the bytes a terminal expects.
fn key_bytes(names: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for name in names.split_whitespace() {
        let known = match name.to_ascii_lowercase().as_str() {
            "enter" | "return" => b"\r",
            "tab" => b"\t",
            "escape" | "esc" => b"\x1b",
            "backspace" => b"\x7f",
            "space" => b" ",
            "up" => b"\x1b[A" as &[u8],
            "down" => b"\x1b[B",
            "right" => b"\x1b[C",
            "left" => b"\x1b[D",
            "pageup" => b"\x1b[5~",
            "pagedown" => b"\x1b[6~",
            "home" => b"\x1b[H",
            "end" => b"\x1b[F",
            chord => {
                let letter = chord
                    .strip_prefix("ctrl-")
                    .or_else(|| chord.strip_prefix("ctrl+"));
                match letter.map(str::as_bytes) {
                    Some(&[letter @ b'a'..=b'z']) => bytes.push(letter - b'a' + 1),
                    _ => return Err(format!("unsupported key \"{name}\"")),
                }
                continue;
            }
        };
        bytes.extend_from_slice(known);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::key_bytes;

    #[test]
    fn key_names_become_the_bytes_a_terminal_expects() {
        assert_eq!(key_bytes("Enter ctrl-c CTRL+Z").unwrap(), b"\r\x03\x1a");
        assert_eq!(
            key_bytes("esc up pagedown home").unwrap(),
            b"\x1b\x1b[A\x1b[6~\x1b[H"
        );
        assert_eq!(key_bytes("space backspace tab").unwrap(), b" \x7f\t");
        for unknown in ["f13", "ctrl-1", "ctrl-", "alt-x"] {
            assert_eq!(
                key_bytes(&format!("enter {unknown}")),
                Err(format!("unsupported key \"{unknown}\""))
            );
        }
    }
}
