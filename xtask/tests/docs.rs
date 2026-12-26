//! `docs/architecture.md` is the only document about how Cate is built, and it
//! stays short: behaviour is pinned by tests, not described.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const MAX_LINES: usize = 400;

/// Documents for people who use or contribute to Cate.
const PROJECT_DOCUMENTS: [&str; 6] = [
    "README.md",
    "AGENTS.md",
    "CLAUDE.md",
    "CONTRIBUTING.md",
    "CHANGELOG.md",
    "docs/architecture.md",
];

/// Folders whose texts explain or belong to what stands next to them: test
/// inputs, native code, shipped skills, licences, vendored sources, evidence.
const EXPLAINED_FOLDERS: [&str; 9] = [
    "assets/",
    "fixtures/",
    "fuzz/",
    "ios/",
    "licenses/",
    "native/",
    "reports/",
    "scripts/",
    "third_party/",
];

const CODE: [&str; 12] = [
    "rs", "toml", "swift", "m", "h", "py", "sh", "js", "mjs", "ts", "yml", "yaml",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned()
}

fn read(file: &str) -> String {
    String::from_utf8_lossy(&fs::read(root().join(file)).unwrap()).into_owned()
}

/// Every file Git tracks, deleted ones left out.
fn files() -> Vec<String> {
    let output = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root())
        .output()
        .expect("list the tracked files");
    assert!(output.status.success(), "git ls-files failed");
    let files: Vec<_> = String::from_utf8(output.stdout)
        .unwrap()
        .split_terminator('\0')
        .filter(|file| root().join(file).exists())
        .map(str::to_owned)
        .collect();
    assert!(files.iter().any(|file| file == "docs/architecture.md"));
    files
}

fn is_unexplained_document(file: &str) -> bool {
    let document = file.ends_with(".md") || file.ends_with(".mdx") || file.starts_with("docs/");
    document
        && !PROJECT_DOCUMENTS.contains(&file)
        && !EXPLAINED_FOLDERS
            .iter()
            .any(|folder| file.starts_with(folder))
}

/// Whether `text` names the architecture together with a section number.
fn cites_a_section(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.match_indices("architecture").any(|(at, name)| {
        let rest = &text[at + name.len()..];
        let rest = rest.strip_prefix(".md").unwrap_or(rest);
        let rest = rest.strip_prefix(',').unwrap_or(rest);
        let Some(rest) = rest.strip_prefix(' ') else {
            return false;
        };
        let rest = ["sections ", "section ", "§"]
            .iter()
            .find_map(|word| rest.strip_prefix(word))
            .unwrap_or(rest);
        rest.starts_with(|first: char| first.is_ascii_digit())
    })
}

#[test]
fn the_architecture_stays_under_400_lines() {
    let lines = read("docs/architecture.md").lines().count();
    assert!(
        lines < MAX_LINES,
        "docs/architecture.md has {lines} lines; remove something before adding"
    );
}

#[test]
fn there_is_no_other_document() {
    let others: Vec<_> = files()
        .into_iter()
        .filter(|file| is_unexplained_document(file))
        .collect();
    assert!(
        others.is_empty(),
        "pin behaviour with a test instead of a document: {others:#?}"
    );
    for refused in [
        "docs/design.md",
        "docs/notes.txt",
        "crates/cate-model/NOTES.md",
    ] {
        assert!(is_unexplained_document(refused), "{refused}");
    }
}

#[test]
fn agents_md_and_claude_md_only_point_to_the_architecture() {
    for file in ["AGENTS.md", "CLAUDE.md"] {
        let text = read(file);
        assert_eq!(text.trim().lines().count(), 1, "{file} is one line");
        assert!(text.contains("docs/architecture.md"), "{file}");
    }
}

#[test]
fn code_cites_no_section_number_of_the_architecture() {
    let citing: Vec<_> = files()
        .into_iter()
        .filter(|file| !file.starts_with("third_party/"))
        .filter(|file| {
            Path::new(file)
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| CODE.contains(&extension))
        })
        .filter(|file| cites_a_section(&read(file)))
        .collect();
    assert!(
        citing.is_empty(),
        "sections move; name the rule instead: {citing:#?}"
    );
    for number in ["7.4", "section 3", "§9"] {
        assert!(cites_a_section(&format!("(architecture {number})")));
        assert!(cites_a_section(&format!("docs/architecture.md, {number}")));
    }
    assert!(!cites_a_section("the target architecture is arm64"));
}

/// Every `name` in backticks of `text`.
fn quoted(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// The cells of the table rows between `from` and `to` in the architecture.
fn rows(text: &str, from: &str, to: &str) -> Vec<(String, String)> {
    let start = text.find(from).unwrap();
    let end = start + text[start..].find(to).unwrap();
    text[start..end]
        .lines()
        .filter(|line| line.starts_with("| "))
        .filter_map(|line| {
            let mut cells = line.trim_matches('|').split(" | ");
            Some((
                cells.next()?.trim().to_owned(),
                cells.next()?.trim().to_owned(),
            ))
        })
        .filter(|(first, _)| first != "Module" && first != "Concern")
        .collect()
}

#[test]
fn the_architecture_names_every_module_there_is_and_none_that_is_gone() {
    let text = read("docs/architecture.md");
    let files = files();
    let exists = |name: &str| {
        let ends = [format!("/{name}.rs"), format!("/{name}/")];
        files.iter().any(|file| {
            file.starts_with(&format!("crates/cate-{}/", name.replace('_', "-")))
                || file.starts_with("crates/")
                    && (file.ends_with(&ends[0]) || file.contains(&ends[1]))
        })
    };
    let named: Vec<_> = rows(&text, "## 6. Modules", "## 7.")
        .iter()
        .flat_map(|(modules, _)| quoted(modules))
        .filter(|name| !name.contains('/'))
        .map(str::to_owned)
        .collect();
    assert!(named.len() > 20, "{named:?}");
    let gone: Vec<_> = named.iter().filter(|name| !exists(name)).collect();
    assert!(gone.is_empty(), "no such module: {gone:?}");
    // The model's table is complete.
    let unnamed: Vec<_> = files
        .iter()
        .filter_map(|file| file.strip_prefix("crates/cate-model/src/"))
        .filter(|file| !file.contains('/'))
        .filter_map(|file| file.strip_suffix(".rs"))
        .filter(|module| *module != "lib" && !named.iter().any(|name| name == module))
        .collect();
    assert!(unnamed.is_empty(), "cate-model modules: {unnamed:?}");
}

#[test]
fn each_home_of_a_concern_is_where_the_architecture_says() {
    let text = read("docs/architecture.md");
    let files = files();
    let homes = rows(&text, "| Concern | Home |", "## 8.");
    assert!(homes.len() > 20, "{homes:?}");
    let mut missing = Vec::new();
    for (concern, cell) in &homes {
        // Each "`names` (where)" or "`path` (desktop)" of the cell, without
        // the call parentheses of a name.
        let cell = cell.replace("(...)", "").replace("()", "");
        for part in cell.split(')').filter(|part| part.contains('(')) {
            let (names, place) = part.rsplit_once('(').unwrap();
            let names = quoted(names);
            let (root, path) = match place.strip_prefix("desktop") {
                Some(path) => ("crates/cate-desktop/src/", quoted(path).first().copied()),
                None => ("crates/", quoted(place).first().copied()),
            };
            let path = match (path, names.first()) {
                (Some(path), _) => path.to_owned(),
                // "`path` (desktop)": the name is the path.
                (None, Some(path)) if path.contains('/') => (*path).to_owned(),
                _ => String::new(),
            };
            let path = match path.split_once('/') {
                Some((krate, rest)) if krate.starts_with("cate-") => format!("{krate}/src/{rest}"),
                _ => path,
            };
            let within: Vec<_> = files
                .iter()
                .filter(|file| {
                    let Some(rest) = file.strip_prefix(root) else {
                        return false;
                    };
                    let rest = rest.strip_prefix("native_ui/").unwrap_or(rest);
                    path.is_empty()
                        || rest == format!("{path}.rs")
                        || rest.starts_with(&format!("{path}/"))
                })
                .collect();
            if within.is_empty() {
                missing.push(format!("{concern}: no `{path}`"));
                continue;
            }
            let code: String = within.iter().map(|file| read(file)).collect();
            for name in names.iter().filter(|name| !name.contains('/')) {
                let name = name.rsplit([':', '.']).next().unwrap();
                let name = name.split(['(', '<']).next().unwrap();
                let declared = [
                    "fn", "struct", "enum", "trait", "const", "static", "type", "mod",
                ]
                .iter()
                .any(|kind| {
                    let declaration = format!("{kind} {name}");
                    code.match_indices(&declaration).any(|(at, _)| {
                        let after = code[at + declaration.len()..].chars().next();
                        !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
                    })
                });
                if !declared {
                    missing.push(format!("{concern}: no `{name}` in `{path}`"));
                }
            }
        }
    }
    assert!(missing.is_empty(), "{missing:#?}");
}
