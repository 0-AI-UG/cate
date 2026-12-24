//! The keys `cate browser press` takes: `Enter`, `a`, `Meta+a`,
//! `Shift+ArrowDown`.
use serde::{Deserialize, Serialize};
use std::str::FromStr;

const NAMED: [&str; 14] = [
    "Enter",
    "Tab",
    "Escape",
    "Backspace",
    "Delete",
    "Space",
    "ArrowLeft",
    "ArrowUp",
    "ArrowRight",
    "ArrowDown",
    "PageUp",
    "PageDown",
    "Home",
    "End",
];

/// One key with the modifiers held, as the caller wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PagePress {
    /// A name of the list above or one character.
    pub key: String,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub meta: bool,
}

impl PagePress {
    pub fn valid(&self) -> bool {
        let mut characters = self.key.chars();
        NAMED.contains(&self.key.as_str())
            || matches!((characters.next(), characters.next()), (Some(key), None)
                if !key.is_control() && key != ' ')
    }
}

impl FromStr for PagePress {
    type Err = String;

    fn from_str(spec: &str) -> Result<Self, String> {
        // A plus at the end is the key itself.
        let mut parts = Vec::new();
        let mut rest = spec;
        while let Some(at) = rest.find('+').filter(|at| at + 1 < rest.len()) {
            parts.push(&rest[..at]);
            rest = &rest[at + 1..];
        }
        let named = rest.to_ascii_lowercase();
        let key = match named.as_str() {
            "return" => "Enter",
            "esc" => "Escape",
            " " => "Space",
            "up" => "ArrowUp",
            "down" => "ArrowDown",
            "left" => "ArrowLeft",
            "right" => "ArrowRight",
            _ => NAMED
                .into_iter()
                .find(|name| name.eq_ignore_ascii_case(rest))
                .unwrap_or(rest),
        };
        let mut press = Self {
            key: key.to_owned(),
            shift: false,
            control: false,
            alt: false,
            meta: false,
        };
        for (index, part) in parts.into_iter().enumerate() {
            match part {
                "Shift" => press.shift = true,
                "Control" | "Ctrl" => press.control = true,
                "Alt" | "Option" => press.alt = true,
                "Meta" | "Cmd" | "Command" => press.meta = true,
                _ if index == 0 && part.eq_ignore_ascii_case("cmd") => press.meta = true,
                unknown => return Err(format!("unsupported-key-modifier:{unknown}")),
            }
        }
        if press.valid() {
            Ok(press)
        } else {
            Err(format!("unsupported-key:{key}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_read_with_its_modifiers() {
        let held = |spec: &str| {
            let press: PagePress = spec.parse().unwrap();
            let held = [
                (press.shift, 'S'),
                (press.control, 'C'),
                (press.alt, 'A'),
                (press.meta, 'M'),
            ];
            let held: String = held
                .into_iter()
                .filter_map(|(held, name)| held.then_some(name))
                .collect();
            (held, press.key)
        };
        let expected = |held: &str, key: &str| (held.to_owned(), key.to_owned());
        assert_eq!(held("Enter"), expected("", "Enter"));
        assert_eq!(held("Return"), expected("", "Enter"));
        assert_eq!(held("enter"), expected("", "Enter"));
        assert_eq!(held("cmd+a"), expected("M", "a"));
        assert_eq!(held("Shift+1"), expected("S", "1"));
        assert_eq!(held("Ctrl+Option+Up"), expected("CA", "ArrowUp"));
        assert_eq!(held("Meta+Shift+z"), expected("SM", "z"));
        assert_eq!(held("+"), expected("", "+"));
        assert_eq!(held("Ctrl++"), expected("C", "+"));
        assert_eq!(held(" "), expected("", "Space"));
        for (spec, problem) in [
            ("Hyper+a", "unsupported-key-modifier:Hyper"),
            ("F13", "unsupported-key:F13"),
            ("", "unsupported-key:"),
        ] {
            assert_eq!(spec.parse::<PagePress>(), Err(problem.to_owned()));
        }
    }
}
