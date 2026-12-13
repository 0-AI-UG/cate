//! `cate editor open <path[:line[:column]]>` (legacy `cate.editor.openFile`):
//! the runtime opens a workspace file in a Files panel, reusing one that
//! already shows it.
use super::*;
use crate::file_rpc::FilePath;
/// The longest absolute path a caller may name.
pub const MAX_EDITOR_PATH_BYTES: usize = 4096;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorOpenRequest {
    /// Absolute on the runtime machine: the CLI resolves a relative path
    /// against its own working directory.
    pub path: FilePath,
    pub line: Option<u32>,
    pub column: Option<u32>,
}
impl EditorOpenRequest {
    pub fn valid(&self) -> bool {
        let absolute = match &self.path {
            FilePath::Utf8(path) => path.starts_with('/') && path.len() <= MAX_EDITOR_PATH_BYTES,
            FilePath::UnixBytes(path) => {
                path.first() == Some(&b'/') && path.len() <= MAX_EDITOR_PATH_BYTES
            }
            FilePath::WindowsUtf16(_) => false,
        };
        absolute
            && self.line.is_none_or(|line| line > 0)
            && self.column.is_none_or(|column| column > 0)
            && (self.column.is_none() || self.line.is_some())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorOpened {
    pub panel: PanelId,
    /// False when a Files panel already showed the file.
    pub created: bool,
}

/// `cate editor active`: the file of the targeted Files panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorActiveRequest {
    pub target: Option<String>,
}
impl EditorActiveRequest {
    pub fn valid(&self) -> bool {
        self.panel_request().valid()
    }
    pub fn panel_request(&self) -> PanelRequest {
        PanelRequest {
            target: self.target.clone(),
            kind: Some(PanelKind::Editor),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorActive {
    pub panel: PanelId,
    /// Absolute on the runtime machine; none while the panel shows no file.
    pub file: Option<String>,
    pub dirty: bool,
}

/// Splits a trailing `:line` or `:line:column` from a written file target
/// (legacy `splitFileTarget`). A path without one is returned whole.
pub fn split_file_target(target: &str) -> (&str, Option<u32>, Option<u32>) {
    let number = |text: &str| {
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u32>().ok())
            .flatten()
    };
    if let Some((rest, last)) = target.rsplit_once(':')
        && let Some(last) = number(last)
        && !rest.is_empty()
    {
        if let Some((path, line)) = rest.rsplit_once(':')
            && let Some(line) = number(line)
            && !path.is_empty()
        {
            return (path, Some(line), Some(last));
        }
        return (rest, Some(last), None);
    }
    (target, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_targets_split_like_legacy() {
        assert_eq!(
            split_file_target("src/app.tsx:42:7"),
            ("src/app.tsx", Some(42), Some(7))
        );
        assert_eq!(
            split_file_target("src/app.tsx:42"),
            ("src/app.tsx", Some(42), None)
        );
        assert_eq!(
            split_file_target("/abs/file.ts"),
            ("/abs/file.ts", None, None)
        );
        assert_eq!(split_file_target("a:b:3"), ("a:b", Some(3), None));
        assert_eq!(split_file_target(":4"), (":4", None, None));
    }

    #[test]
    fn requests_name_an_absolute_path_and_positive_positions() {
        let request = |path: &str, line, column| EditorOpenRequest {
            path: FilePath::Utf8(path.into()),
            line,
            column,
        };
        assert!(request("/w/a.rs", Some(1), Some(2)).valid());
        assert!(!request("w/a.rs", None, None).valid());
        assert!(!request("/w/a.rs", Some(0), None).valid());
        assert!(!request("/w/a.rs", None, Some(3)).valid());
    }
}
