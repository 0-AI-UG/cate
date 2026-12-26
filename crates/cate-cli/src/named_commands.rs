//! The bundled skill and Cate's messages name only commands that exist.
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Words after "cate" in source text that name no command.
const NOT_COMMANDS: [&str; 5] = ["cli", "connect", "managed", "token", "worktree"];

fn files(directory: &Path, extension: &str, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, extension, found);
        } else if path.extension().is_some_and(|own| own == extension) {
            found.push(path);
        }
    }
}

/// What follows each "cate " of the line, up to the end of the command.
fn named(line: &str) -> impl Iterator<Item = &str> {
    line.match_indices("cate ").filter_map(|(at, name)| {
        let before = line[..at].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || "_-".contains(c)) {
            return None;
        }
        let rest = &line[at + name.len()..];
        let end = rest.find(['`', '#', '|', '\\']).unwrap_or(rest.len());
        Some(&rest[..end]).filter(|rest| rest.starts_with(|c: char| c.is_ascii_lowercase()))
    })
}

/// The name `word` starts with, without the code or punctuation behind it.
fn word(word: &str) -> &str {
    let end = word.find(|c: char| !c.is_ascii_alphanumeric() && c != '-');
    word[..end.unwrap_or(word.len())].trim_end_matches('-')
}

/// Why `line`, the text after "cate ", is no command of this CLI.
fn problem(line: &str, flags: bool) -> Option<String> {
    let mut words = line.split_whitespace();
    let mut command = super::commands();
    while command.has_subcommands() {
        let name = word(words.next().unwrap_or_default());
        let Some(next) = command.find_subcommand(name) else {
            return Some(format!("{} has no command {name:?}", command.get_name()));
        };
        command = next.clone();
    }
    let known = |flag: &str| {
        flag == "help"
            || command.get_arguments().any(|argument| {
                argument.get_long() == Some(flag)
                    || argument
                        .get_all_aliases()
                        .is_some_and(|aliases| aliases.contains(&flag))
            })
    };
    words
        .filter(|_| flags)
        .filter_map(|part| part.strip_prefix("--").map(word))
        .find(|flag| !known(flag))
        .map(|flag| format!("{} has no --{flag}", command.get_name()))
}

#[test]
fn a_missing_command_or_flag_is_noticed() {
    assert_eq!(problem("panel list --json", true), None);
    assert_eq!(problem("canvas note list\".into());", false), None);
    assert!(problem("panels list", true).is_some());
    assert!(problem("panel get", true).is_some());
    assert!(problem("panel list --after x", true).is_some());
    let line = "crate one, `cate panel list` and $(cate agent list) # cate";
    assert_eq!(
        named(line).collect::<Vec<_>>(),
        ["panel list", "agent list) "]
    );
}

#[test]
fn the_skill_and_the_messages_name_only_commands_that_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut problems = Vec::new();
    let mut checked = [0, 0];
    let mut check = |extension: &str, directory: PathBuf| {
        let skill = extension == "md";
        let mut paths = Vec::new();
        files(&directory, extension, &mut paths);
        for path in paths {
            let text = fs::read_to_string(&path).unwrap();
            for (number, line) in text.lines().enumerate() {
                if !skill && line.trim_start().starts_with("//")
                    || path.ends_with("named_commands.rs")
                {
                    continue;
                }
                for named in named(line) {
                    let first = named.split(' ').next().map(word).unwrap_or_default();
                    if !skill && NOT_COMMANDS.contains(&first) {
                        continue;
                    }
                    // `cate panel` and `cate panel --help` name a group.
                    let group = named.trim_end();
                    let group = group.strip_suffix(" --help").unwrap_or(group);
                    if skill && super::commands().find_subcommand(group).is_some() {
                        continue;
                    }
                    checked[usize::from(skill)] += 1;
                    if let Some(problem) = problem(named, skill) {
                        problems.push(format!("{}:{}: {problem}", path.display(), number + 1));
                    }
                }
            }
        }
    };
    check("md", root.join("assets/skills/cate-cli"));
    for entry in fs::read_dir(root.join("crates")).unwrap() {
        let source = entry.unwrap().path().join("src");
        if source.is_dir() {
            check("rs", source);
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(checked[0] > 10 && checked[1] > 50, "{checked:?}");
}
