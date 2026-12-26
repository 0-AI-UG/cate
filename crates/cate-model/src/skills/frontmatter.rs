//! The `---` block at the top of a SKILL.md. Only what Cate needs is read, and
//! only the name is rewritten, so everything else in it stays as it is.

use std::collections::BTreeMap;

/// The fields of a SKILL.md's leading block.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Frontmatter(BTreeMap<String, String>);

/// The block's lines and what follows it.
fn split(text: &str) -> Option<(&str, &str)> {
    let start = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    let mut end = 0;
    for line in start.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            let block = start[..end].trim_end_matches(['\r', '\n']);
            return Some((block, &start[end + line.len()..]));
        }
        end += line.len();
    }
    None
}

/// A block scalar's lines without the indentation they share.
fn dedent(lines: &[&str]) -> Vec<String> {
    let indent = |line: &&str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let filled = lines.iter().filter(|line| !line.trim().is_empty());
    let shared = filled.map(indent).min().unwrap_or(0);
    lines
        .iter()
        .map(|line| line.get(shared..).unwrap_or_default().to_owned())
        .collect()
}

impl Frontmatter {
    pub fn parse(text: &str) -> Self {
        let mut fields = BTreeMap::new();
        let Some((block, _)) = split(text) else {
            return Self(fields);
        };
        let mut lines = block.lines().peekable();
        while let Some(line) = lines.next() {
            let Some((key, value)) = line.split_once(':').filter(|(key, _)| {
                let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
                !key.is_empty() && key.chars().all(part)
            }) else {
                continue;
            };
            let value = value.trim();
            // `key: |` keeps its lines, `key: >` folds them. A description may
            // also go on over indented lines without either.
            let scalar = matches!(value, "|" | ">" | "|+" | "|-" | ">+" | ">-");
            let plain = key == "description" && !value.starts_with(['"', '\'']);
            let value = if scalar || plain {
                let mut block = Vec::new();
                while let Some(line) =
                    lines.next_if(|line| line.trim().is_empty() || line.starts_with([' ', '\t']))
                {
                    block.push(line);
                }
                let mut body = dedent(&block);
                if !scalar && !value.is_empty() {
                    body.insert(0, value.to_owned());
                }
                if value.starts_with('|') {
                    body.join("\n").trim().to_owned()
                } else {
                    fold(&body)
                }
            } else {
                let value = value.strip_prefix(['"', '\'']).unwrap_or(value);
                value.strip_suffix(['"', '\'']).unwrap_or(value).to_owned()
            };
            fields.insert(key.to_owned(), value);
        }
        Self(fields)
    }

    pub fn name(&self) -> Option<&str> {
        self.0
            .get("name")
            .map(String::as_str)
            .filter(|name| !name.is_empty())
    }

    /// The description on one line; empty without one.
    pub fn description(&self) -> String {
        let text = self.0.get("description").map_or("", String::as_str);
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    pub fn tags(&self) -> Vec<String> {
        let tags = self.0.get("tags").map_or("", String::as_str);
        let tags = tags.split(',').map(|tag| tag.trim_matches(['[', ']', ' ']));
        let tags = tags.filter(|tag| !tag.is_empty());
        tags.map(str::to_owned).collect()
    }
}

/// Lines of a paragraph become one; an empty line parts two.
fn fold(lines: &[String]) -> String {
    let paragraphs = lines.split(|line| line.trim().is_empty());
    let folded = paragraphs.filter(|lines| !lines.is_empty());
    folded
        .map(|lines| lines.join(" ").trim().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The SKILL.md `text` with `name` in its frontmatter, as the standard wants
/// it to equal the folder. A file without frontmatter gets some.
pub fn with_name(text: &str, name: &str) -> String {
    let Some((block, rest)) = split(text) else {
        return format!("---\nname: {name}\n---\n\n{text}");
    };
    let mut named = false;
    let mut lines: Vec<_> = block
        .lines()
        .map(|line| {
            if line.starts_with("name:") {
                named = true;
                format!("name: {name}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    if !named {
        lines.insert(0, format!("name: {name}"));
    }
    format!("---\n{}\n---\n{rest}", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_is_read_from_every_way_to_write_it() {
        for (block, expected) in [
            ("description: Plain text", "Plain text"),
            ("description: \"Quoted: text\"", "Quoted: text"),
            ("description: >-\n  Folded\n  text", "Folded text"),
            ("description: |\n  Two\n  lines", "Two lines"),
            ("description:\n  On the next\n  line", "On the next line"),
            ("description: Goes\n  on\nlicense: MIT", "Goes on"),
            ("license: MIT", ""),
        ] {
            let text = format!("---\nname: pdf\n{block}\n---\nBody\n");
            let read = Frontmatter::parse(&text);
            assert_eq!(read.name(), Some("pdf"));
            assert_eq!(read.description(), expected, "{block}");
        }
        assert_eq!(Frontmatter::parse("# No frontmatter").name(), None);
        assert_eq!(Frontmatter::parse("---\nname: open").name(), None);
    }

    #[test]
    fn only_the_name_is_rewritten() {
        let text = "---\r\nmetadata:\r\n  name: inner\r\nname: Old Name\r\n---\r\nBody\r\n";
        assert_eq!(
            with_name(text, "new"),
            "---\nmetadata:\n  name: inner\nname: new\n---\nBody\r\n"
        );
        assert_eq!(
            with_name("---\ndescription: x\n---\nBody", "new"),
            "---\nname: new\ndescription: x\n---\nBody"
        );
        assert_eq!(with_name("Body", "new"), "---\nname: new\n---\n\nBody");
    }
}
