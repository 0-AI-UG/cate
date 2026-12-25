//! What Git itself put into the checkout, which nobody edited.

use super::{files::names, *};

impl Snapshot<'_> {
    /// Leaves out the files Git itself put at their content in HEAD.
    pub(super) fn leave_moves_out(
        &self,
        changes: &mut Vec<Change>,
        previous: &State,
        head: &str,
        tree: &str,
    ) -> Result<(), RpcError> {
        if changes.is_empty() || head.is_empty() {
            return Ok(());
        }
        let steps = match head_steps(&self.head_log(), previous) {
            Some(steps) => steps,
            None if previous.head == head => Vec::new(),
            // Without a log this cannot be told, so all of it counts.
            None => return Ok(()),
        };
        let from_head = self.differing(&[head, tree])?;
        // A merge that stopped on conflicts put the other side's files there.
        let merging = fs::read_to_string(self.layout.admin.join("MERGE_HEAD")).ok();
        let from_merge = merging
            .as_deref()
            .and_then(|merging| merging.lines().next())
            .filter(|commit| valid_commit(commit))
            .map(|commit| self.differing(&[commit, tree]))
            .transpose()?;
        let unversioned = (!previous.head.is_empty())
            .then(|| self.differing(&["--diff-filter=A", &previous.head, &previous.tree]))
            .transpose()?;
        // Commits made meanwhile hold edits if they are still in HEAD: not
        // switched or reset away from, or written anew by a rebase.
        let mut committed = BTreeSet::new();
        for (index, step) in steps.iter().enumerate() {
            if !step.commits() {
                continue;
            }
            let arguments = ["merge-base", "--is-ancestor", &step.commit, head];
            if steps[index + 1..].iter().any(HeadStep::rewrites)
                || self.git(&arguments, 1024).is_ok()
            {
                // Of a merge only what differs from both sides: its resolved
                // conflicts.
                committed.extend(self.differing(&["-c", "--root", &step.commit])?);
            }
        }
        changes.retain(|change| {
            committed.contains(&change.path)
                || from_head.contains(&change.path)
                    && from_merge
                        .as_ref()
                        .is_none_or(|merge| merge.contains(&change.path))
                // HEAD never had it, so nothing of Git's removed it.
                || change.kind == ChangeKind::Deleted
                    && unversioned
                        .as_ref()
                        .is_none_or(|unversioned| unversioned.contains(&change.path))
        });
        Ok(())
    }

    fn differing(&self, arguments: &[&str]) -> Result<BTreeSet<PathBuf>, RpcError> {
        let arguments = [
            &[
                "diff-tree",
                "-r",
                "-z",
                "--name-only",
                "--no-renames",
                "--no-commit-id",
            ],
            arguments,
        ]
        .concat();
        Ok(names(&self.git(&arguments, MAX_LIST_BYTES)?).collect())
    }
}

/// One move of HEAD, as its log tells it.
struct HeadStep {
    commit: String,
    message: String,
}

impl HeadStep {
    fn commits(&self) -> bool {
        let rest = self.message.strip_prefix("commit");
        rest.is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
            || self.message.contains(" (continue):")
    }

    fn rewrites(&self) -> bool {
        (self.message.starts_with("rebase") || self.message.starts_with("pull"))
            && [" (start):", " (pick):", " (finish):"]
                .iter()
                .any(|step| self.message.contains(step))
    }
}

/// What moved HEAD since `previous`, oldest first; `None` when its log cannot
/// say, because none is kept or it was rewritten.
fn head_steps(log: &Path, previous: &State) -> Option<Vec<HeadStep>> {
    let log = fs::read(log).ok()?;
    let new = log.get(usize::try_from(previous.log).ok()?..)?;
    let new = String::from_utf8_lossy(new);
    let mut before = None;
    let mut steps = Vec::new();
    for line in new.lines().filter(|line| !line.is_empty()) {
        let (commits, message) = line.split_once('\t').unwrap_or((line, ""));
        let mut commits = commits.split(' ');
        before.get_or_insert(commits.next()?.to_owned());
        steps.push(HeadStep {
            commit: commits.next()?.to_owned(),
            message: message.to_owned(),
        });
    }
    let follows = before.is_none_or(|before| {
        before == previous.head
            || previous.head.is_empty() && before.bytes().all(|byte| byte == b'0')
    });
    follows.then_some(steps)
}
