//! Paths pasted at a terminal prompt: shell-escaped words, and for a remote
//! workspace the dropped files copied into its `.cate/tmp` first, as the
//! legacy terminal did, so the remote shell can name them.

use super::file_drop::{self, DEFAULT_DROP_PARENT, MAX_DROP_FILES};
use cate_desktop::LocalReconnectSession;
use cate_protocol::file_rpc::{CreateEntryRequest, FilePath};
use std::path::PathBuf;

/// Words as one space-separated, shell-escaped line; none for an empty or
/// control-character word (a newline would run the line before the person
/// sees it).
pub(super) fn shell_words<'a>(words: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let escaped = words
        .into_iter()
        .map(|word| {
            (!word.is_empty() && !word.chars().any(char::is_control)).then(|| shell_escape(word))
        })
        .collect::<Option<Vec<_>>>()?;
    (!escaped.is_empty()).then(|| escaped.join(" "))
}

fn shell_escape(word: &str) -> String {
    if word
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || "_./:@~=-".contains(ch))
    {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// Copies dropped local files into the workspace's `.cate/tmp` and returns
/// their paths to paste: under `root` when the workspace folder is known on
/// its machine, else relative to the workspace.
pub(super) async fn import_for_paste(
    client: &mut LocalReconnectSession,
    root: Option<&str>,
    paths: Vec<PathBuf>,
) -> Result<String, String> {
    if paths.len() > MAX_DROP_FILES {
        return Err(format!("Drop up to {MAX_DROP_FILES} files at a time."));
    }
    let mut words = Vec::new();
    for path in paths {
        let (name, bytes) = file_drop::capture(path)
            .await
            .map_err(|error| format!("Could not read a dropped file. {error}"))?;
        let created = client
            .import_workspace_file(
                CreateEntryRequest {
                    parent: FilePath::Utf8(DEFAULT_DROP_PARENT.into()),
                    name,
                },
                bytes,
                None,
            )
            .await
            .map_err(|error| {
                format!("Could not copy a dropped file into the workspace. {error}")
            })?;
        words.push(remote_path(root, created)?);
    }
    shell_words(words.iter().map(String::as_str))
        .ok_or_else(|| "The dropped files cannot be named on a shell line.".into())
}

fn remote_path(root: Option<&str>, created: FilePath) -> Result<String, String> {
    let FilePath::Utf8(relative) = created else {
        return Err("A dropped file's name cannot be named on a shell line.".into());
    };
    Ok(match root {
        Some(root) => format!("{}/{relative}", root.trim_end_matches('/')),
        None => relative,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_escaped_like_legacy_and_control_characters_refuse_the_line() {
        assert_eq!(
            shell_words(["/tmp/a.txt", "/tmp/with space", "/tmp/it's"]).unwrap(),
            "/tmp/a.txt '/tmp/with space' '/tmp/it'\\''s'"
        );
        assert_eq!(shell_words(["$(rm -rf ~)"]).unwrap(), "'$(rm -rf ~)'");
        assert_eq!(shell_words(["a\nb"]), None);
        assert_eq!(shell_words([]), None);
    }

    #[test]
    fn imported_files_are_named_where_the_remote_shell_sees_them() {
        let created = || FilePath::Utf8(".cate/tmp/report.pdf".into());
        assert_eq!(
            remote_path(Some("/home/me/project/"), created()).unwrap(),
            "/home/me/project/.cate/tmp/report.pdf"
        );
        assert_eq!(
            remote_path(None, created()).unwrap(),
            ".cate/tmp/report.pdf"
        );
        assert!(remote_path(None, FilePath::UnixBytes(b"\xff".to_vec())).is_err());
    }
}
