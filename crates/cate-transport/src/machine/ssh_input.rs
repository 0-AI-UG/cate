use super::{SshTarget, invalid, valid_host};
use std::{io, num::NonZeroU16, path::PathBuf, str::FromStr};

pub(super) fn words(value: &str, comments: bool) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = None::<String>;
    let mut quote = None;
    for ch in value.chars() {
        if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            } else {
                word.get_or_insert_with(String::new).push(ch);
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            word.get_or_insert_with(String::new);
        } else if ch.is_ascii_whitespace() {
            words.extend(word.take());
        } else if comments && ch == '#' && word.is_none() {
            break;
        } else {
            word.get_or_insert_with(String::new).push(ch);
        }
    }
    words.extend(word);
    quote.is_none().then_some(words)
}

impl FromStr for SshTarget {
    type Err = io::Error;

    /// Read an SSH alias, user@host, or an ssh command with -p, -i, -J and -l.
    fn from_str(text: &str) -> io::Result<Self> {
        let mut args = words(text, false)
            .ok_or_else(|| invalid("unclosed SSH quote"))?
            .into_iter()
            .peekable();
        if args.peek().is_some_and(|arg| arg == "ssh") {
            args.next();
        }

        let mut destination = None;
        let mut port = None;
        let mut identity_file = None;
        let mut jump = None;
        let mut login = None;
        let mut options = true;
        while let Some(argument) = args.next() {
            if options && argument == "--" {
                options = false;
                continue;
            }
            if options && let Some(flag) = argument.strip_prefix('-') {
                let (option, inline) = match flag.as_bytes().first() {
                    Some(option @ (b'p' | b'i' | b'J' | b'l')) => (*option, &flag[1..]),
                    _ => return Err(invalid("unsupported SSH option; use an SSH config alias")),
                };
                let value = if inline.is_empty() {
                    args.next()
                        .ok_or_else(|| invalid("SSH option needs a value"))?
                } else {
                    inline.to_owned()
                };
                match option {
                    b'p' => {
                        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                            return Err(invalid("invalid SSH port"));
                        }
                        port = Some(
                            value
                                .parse::<NonZeroU16>()
                                .map_err(|_| invalid("invalid SSH port"))?,
                        );
                    }
                    b'i' => identity_file = Some(PathBuf::from(value)),
                    b'J' => jump = Some(value),
                    b'l' => {
                        if !valid_host(&value) || value.contains(['@', ':', '[', ']']) {
                            return Err(invalid("invalid SSH login"));
                        }
                        login = Some(value);
                    }
                    _ => unreachable!(),
                }
            } else if destination.is_none() {
                destination = Some(argument);
            } else {
                return Err(invalid("expected one SSH destination"));
            }
        }
        let mut destination = destination.ok_or_else(|| invalid("enter an SSH destination"))?;
        if let Some(user) = login
            && !destination.contains('@')
        {
            // Validate the host before adding the login so an option-shaped
            // positional argument still fails.
            if !valid_host(&destination) {
                return Err(invalid("invalid SSH destination"));
            }
            destination = format!("{user}@{destination}");
        }
        let target = Self {
            destination,
            port,
            identity_file,
            jump,
        };
        target.validate()?;
        Ok(target)
    }
}

impl SshTarget {
    /// Format a validated UTF-8 target for the SSH input field.
    pub fn format_command(&self) -> io::Result<String> {
        self.validate()?;
        let mut text = String::from("ssh");
        if let Some(port) = self.port {
            text.push_str(" -p ");
            text.push_str(&port.to_string());
        }
        if let Some(path) = &self.identity_file {
            let path = path
                .to_str()
                .ok_or_else(|| invalid("SSH identity path is not UTF-8"))?;
            text.push_str(" -i '");
            text.push_str(&path.replace('\'', "'\"'\"'"));
            text.push('\'');
        }
        if let Some(jump) = &self.jump {
            text.push_str(" -J ");
            text.push_str(jump);
        }
        text.push(' ');
        text.push_str(&self.destination);
        Ok(text)
    }
}
