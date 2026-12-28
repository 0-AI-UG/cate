//! `cate editor open <path[:line[:column]]>` (legacy `cate.editor.openFile`):
//! a workspace file opens in the Files panel already showing it, else in a
//! new one placed next to the calling terminal, in the checkout the file
//! belongs to.
//!
//! An explicit position reveals once in the connected views of this Editor.
use super::CallerService;
use cate_model::{
    Document, EDITOR_DEFINITION, FilePath, Panel, PanelId, PanelKind, WorktreeId, WorktreeStatus,
};
use cate_protocol::{
    DocumentCommandError as CommandError, Reply, RpcError, RpcErrorCode as Code, RpcMethod,
    external_api as api,
};
use std::path::{Path, PathBuf};

fn rejected(code: Code, message: String) -> Reply {
    Reply::Error(RpcError { code, message })
}

impl CallerService {
    pub(super) async fn open_editor_file(&self, request: api::EditorOpenRequest) -> Reply {
        if !request.valid() {
            return rejected(
                Code::InvalidRequest,
                "editor open needs an absolute path".into(),
            );
        }
        let caller = match self
            .trust
            .caller_target(&self.token, api::EDITOR_OPEN)
            .await
        {
            Ok(state) => state.cursor.caller.panel,
            Err(cause) => return super::auth_error(cause),
        };
        let snapshot = match self.document.snapshot().await {
            Ok(snapshot) => snapshot,
            Err(_) => return super::error(Code::Gone),
        };
        let document = &snapshot.document;
        let (worktree, path) = match self.checkout_file(document, &request.path).await {
            Ok(owner) => owner,
            Err(error) => return Reply::Error(error),
        };
        let root = self.trust.workspace_root();
        if let Some((panel, recorded_path)) = showing(root, document, &path, worktree.as_ref()) {
            return self
                .opened_editor(panel, recorded_path, request.line, request.column, false)
                .await;
        }
        let panel = editor_panel(&path);
        let created = self
            .document
            .create_agent_panel(Box::new(move |document, counter| {
                super::agent_start::plan_agent_panel(
                    document, &caller, None, worktree, "editor", panel, counter,
                )
            }))
            .await;
        match created {
            Ok(panel) => {
                self.opened_editor(panel, path, request.line, request.column, true)
                    .await
            }
            Err(CommandError::InvalidBatch(message)) => rejected(Code::InvalidRequest, message),
            Err(_) => rejected(Code::Gone, "the workspace document is unavailable".into()),
        }
    }

    /// The checkout holding `file` and its path there.
    pub(super) async fn checkout_file(
        &self,
        document: &Document,
        file: &FilePath,
    ) -> Result<(Option<WorktreeId>, FilePath), RpcError> {
        let refused = |message| RpcError {
            code: Code::InvalidRequest,
            message,
        };
        let requested = native_path(file)
            .ok_or_else(|| refused("editor open needs an absolute path".into()))?;
        let worktrees: Vec<(WorktreeId, PathBuf)> = document
            .worktrees
            .iter()
            .filter(|(_, worktree)| worktree.status == WorktreeStatus::Ready)
            .map(|(id, worktree)| (id.clone(), PathBuf::from(&worktree.path)))
            .collect();
        let root = self.trust.workspace_root().to_path_buf();
        let shown = requested.display().to_string();
        tokio::task::spawn_blocking(move || workspace_file(&root, &worktrees, &requested))
            .await
            .map_err(|_| RpcError {
                code: Code::Internal,
                message: api::UNAVAILABLE_MESSAGE.into(),
            })?
            .map_err(|problem| refused(problem.message(&shown)))
    }

    async fn opened_editor(
        &self,
        panel: PanelId,
        path: FilePath,
        line: Option<u32>,
        column: Option<u32>,
        created: bool,
    ) -> Reply {
        if let Some(line) = line
            && let Err(error) = self
                .document
                .reveal_editor(panel.clone(), path, line, column)
                .await
        {
            return match error {
                CommandError::Gone(message) => rejected(Code::Gone, message),
                CommandError::LimitExceeded => super::error(Code::ResourceExhausted),
                _ => super::error(Code::Internal),
            };
        }
        api::OpenEditorFile::reply(&api::EditorOpened { panel, created })
            .unwrap_or_else(|_| super::error(Code::Internal))
    }
}

/// The file `panel` shows, absolute on this machine.
pub(super) fn shown_file(root: &Path, document: &Document, panel: &Panel) -> Option<String> {
    let path = native_path(&panel.editor_file_path()?)?;
    let checkout = match &panel.worktree {
        Some(worktree) => Path::new(&document.worktrees.get(worktree)?.path),
        None => root,
    };
    Some(checkout.join(path).display().to_string())
}

/// A Files panel showing `path` of its checkout.
pub(super) fn editor_panel(path: &FilePath) -> Panel {
    let title = match path {
        FilePath::Utf8(path) => path.rsplit('/').next().unwrap_or(path),
        _ => EDITOR_DEFINITION.default_title,
    };
    Panel {
        kind: PanelKind::Editor,
        title: title.to_owned(),
        canvas: None,
        worktree: None,
        fields: [
            ("filePath".to_owned(), serde_json::json!(path)),
            ("hideTree".to_owned(), true.into()),
        ]
        .into(),
    }
}

/// The Files panel of `worktree` already showing `path`, also through a link.
fn showing(
    root: &Path,
    document: &cate_model::Document,
    path: &FilePath,
    worktree: Option<&WorktreeId>,
) -> Option<(PanelId, FilePath)> {
    let path = native_path(path)?;
    let checkout = match worktree {
        Some(worktree) => Path::new(&document.worktrees.get(worktree)?.path),
        None => root,
    };
    let real = checkout.join(&path).canonicalize().ok();
    document.panels.iter().find_map(|(id, panel)| {
        let recorded = panel.editor_file_path()?;
        let written = native_path(&recorded)?;
        (panel.worktree.as_ref() == worktree
            && (written == path
                || real.is_some() && checkout.join(written).canonicalize().ok() == real))
            .then(|| (id.clone(), recorded))
    })
}

fn native_path(path: &FilePath) -> Option<PathBuf> {
    match path {
        FilePath::Utf8(path) => Some(PathBuf::from(path)),
        FilePath::UnixBytes(bytes) => {
            use std::os::unix::ffi::OsStrExt;
            Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
        }
        FilePath::WindowsUtf16(_) => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Problem {
    Missing,
    Directory,
    Outside,
}
impl Problem {
    fn message(&self, path: &str) -> String {
        match self {
            Self::Missing => format!("file not found: {path}"),
            Self::Directory => format!("{path} is a directory"),
            Self::Outside => format!("{path} is outside the workspace"),
        }
    }
}

/// The checkout holding the regular file `file` (a ready worktree, the more
/// specific owner, else the workspace root) and its path there.
fn workspace_file(
    root: &Path,
    worktrees: &[(WorktreeId, PathBuf)],
    file: &Path,
) -> Result<(Option<WorktreeId>, FilePath), Problem> {
    let file = file.canonicalize().map_err(|_| Problem::Missing)?;
    if std::fs::metadata(&file)
        .map_err(|_| Problem::Missing)?
        .is_dir()
    {
        return Err(Problem::Directory);
    }
    let relative = |checkout: &Path| -> Option<(usize, FilePath)> {
        let checkout = checkout.canonicalize().ok()?;
        let relative = file.strip_prefix(&checkout).ok()?.to_str()?;
        if relative.is_empty() || relative.contains(['\\', ':']) {
            return None;
        }
        let path = FilePath::Utf8(relative.to_owned());
        (path.within_limit() && path.is_relative_file())
            .then_some((checkout.components().count(), path))
    };
    worktrees
        .iter()
        .filter_map(|(id, checkout)| Some((relative(checkout)?, Some(id.clone()))))
        .chain(relative(root).map(|found| (found, None)))
        .max_by_key(|((depth, _), _)| *depth)
        .map(|((_, path), worktree)| (worktree, path))
        .ok_or(Problem::Outside)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn files_resolve_to_their_most_specific_checkout() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root().join("workspace");
        let linked = root.join(".cate/worktrees/feature");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(linked.join("src")).unwrap();
        fs::write(root.join("src/app.rs"), "").unwrap();
        fs::write(linked.join("src/app.rs"), "").unwrap();
        fs::write(run.root().join("outside.rs"), "").unwrap();
        let feature = WorktreeId::new("feature").unwrap();
        let worktrees = [(feature.clone(), linked.clone())];
        let file = |path: &str| FilePath::Utf8(path.into());
        assert_eq!(
            workspace_file(&root, &worktrees, &root.join("src/app.rs")),
            Ok((None, file("src/app.rs")))
        );
        assert_eq!(
            workspace_file(&root, &worktrees, &linked.join("src/../src/app.rs")),
            Ok((Some(feature), file("src/app.rs")))
        );
        assert_eq!(
            workspace_file(&root, &worktrees, &root.join("src")),
            Err(Problem::Directory)
        );
        assert_eq!(
            workspace_file(&root, &worktrees, &root.join("src/missing.rs")),
            Err(Problem::Missing)
        );
        assert_eq!(
            workspace_file(&root, &worktrees, &run.root().join("outside.rs")),
            Err(Problem::Outside)
        );
    }
}
