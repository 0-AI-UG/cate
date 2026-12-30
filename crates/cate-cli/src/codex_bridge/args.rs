//! What of the terminal's Codex arguments its server takes.
use std::path::{Component, Path, PathBuf};

/// Options that take a value.
const VALUED: &[&str] = &[
    "-c",
    "--config",
    "--enable",
    "--disable",
    "-i",
    "--image",
    "-m",
    "--model",
    "--local-provider",
    "-p",
    "--profile",
    "-s",
    "--sandbox",
    "-C",
    "--cd",
    "--add-dir",
    "-a",
    "--ask-for-approval",
    "--remote-auth-token-env",
];
/// Those the server reads instead of the terminal's Codex.
const SERVER: &[&str] = &["-c", "--config", "--enable", "--disable"];
/// Those that say Codex is not the interactive one, or brings its own server.
const PLAIN: &[&str] = &[
    "--remote",
    "--cloud",
    "--env",
    "--no-daemon",
    "--worktree",
    "-h",
    "--help",
    "-V",
    "--version",
];
const COMMANDS: &[&str] = &[
    "agents",
    "exec",
    "e",
    "review",
    "login",
    "logout",
    "mcp",
    "plugin",
    "app-server",
    "remote-control",
    "app",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "debug",
    "queue",
    "archive",
    "delete",
    "migrate-rollouts",
    "migrate-nfs-db",
    "unarchive",
    "exec-server",
    "features",
    "help",
    "cloud",
    "apply",
    "a",
];

/// The server's arguments; none when this Codex is not for Cate.
pub fn server_args(args: &[String], cwd: &Path) -> Option<Vec<String>> {
    let mut own = Vec::new();
    let mut folders = Vec::new();
    let mut command = true;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let (name, inline) = match word.split_once('=') {
            Some((name, value)) if word.starts_with("--") => (name, Some(value)),
            _ => (word.as_str(), None),
        };
        if name == "--" {
            break;
        }
        if PLAIN.contains(&name) || command && COMMANDS.contains(&name) {
            return None;
        }
        if !name.starts_with('-') {
            command = false;
            continue;
        }
        if name == "--strict-config" {
            own.push(name.to_owned());
        }
        if !VALUED.contains(&name) {
            continue;
        }
        let Some(value) = inline.or_else(|| words.next().map(String::as_str)) else {
            continue;
        };
        if SERVER.contains(&name) {
            own.extend([name.to_owned(), value.to_owned()]);
        }
        if name == "--add-dir" && !value.is_empty() {
            folders.push(resolve(cwd, value));
        }
    }
    if !folders.is_empty() {
        own.push("-c".into());
        own.push(format!(
            "sandbox_workspace_write.writable_roots={}",
            serde_json::Value::from(folders)
        ));
    }
    Some(own)
}

/// The folder as an absolute path without `.` and `..`, as written.
fn resolve(cwd: &Path, folder: &str) -> String {
    let mut path = PathBuf::new();
    for part in cwd.join(folder).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            part => path.push(part),
        }
    }
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(args: &[&str]) -> Option<Vec<String>> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).into()).collect();
        server_args(&args, Path::new("/work/here"))
    }

    #[test]
    fn the_server_takes_config_features_and_the_added_folders() {
        let own = taken(&[
            "-c",
            "a=\"b c\"",
            "--add-dir",
            "/more",
            "-m",
            "big",
            "--add-dir=../else",
            "--enable=x",
            "--strict-config",
            "fix it",
            "--",
            "--add-dir",
            "--help",
        ]);
        assert_eq!(
            own.unwrap(),
            [
                "-c",
                "a=\"b c\"",
                "--enable",
                "x",
                "--strict-config",
                "-c",
                "sandbox_workspace_write.writable_roots=[\"/more\",\"/work/else\"]",
            ]
        );
    }

    #[test]
    fn what_is_not_the_interactive_codex_or_brings_its_own_server_is_left_alone() {
        for args in [
            &["--no-daemon"][..],
            &["--worktree"],
            &["-m", "big", "--remote", "ws://mine"],
            &["--remote=ws://mine"],
            &["exec", "x"],
            &["-m", "big", "login"],
            &["--version"],
        ] {
            assert_eq!(taken(args), None, "{args:?}");
        }
        // A command's name is one only before the first word of a prompt.
        assert_eq!(taken(&["why", "exec"]), Some(vec![]));
        assert_eq!(taken(&["-m", "exec"]), Some(vec![]));
    }
}
