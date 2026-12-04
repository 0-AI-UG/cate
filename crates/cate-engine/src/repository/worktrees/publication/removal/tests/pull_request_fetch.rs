use super::*;

struct PullRequestRemote {
    _fixture: TestRun,
    workspace: PathBuf,
    storage: PathBuf,
    publisher: PathBuf,
    remote: PathBuf,
    base: String,
}

struct GitState {
    config: Vec<u8>,
    refs: String,
    fetch_head: Vec<u8>,
}

impl PullRequestRemote {
    fn new() -> Self {
        let (fixture, workspace) = fixture();
        let private_root = workspace.parent().unwrap();
        let storage = private_root.join("private");
        let publisher = private_root.join("publisher");
        let remote = private_root.join("remote.git");
        prepare_private_directory(&storage).unwrap();
        git(
            &workspace,
            &["init", "--template=", "--object-format=sha1", "-b", "main"],
        );
        fs::write(workspace.join("base"), b"workspace base\n").unwrap();
        git(&workspace, &["add", "--", "base"]);
        git(&workspace, &["commit", "-m", "base"]);
        let base = git(&workspace, &["rev-parse", "HEAD"]);
        git(
            private_root,
            &[
                "clone",
                "--bare",
                "--no-hardlinks",
                workspace.to_str().unwrap(),
                remote.to_str().unwrap(),
            ],
        );
        git(
            private_root,
            &[
                "clone",
                "--no-hardlinks",
                remote.to_str().unwrap(),
                publisher.to_str().unwrap(),
            ],
        );
        git(
            &workspace,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/owner/project.git",
            ],
        );
        // A native fetch must not consult the workspace's Git configuration.
        let decoy = format!(
            "url.file://{}.insteadOf",
            private_root.join("unused.git").display()
        );
        let fixture_url = format!("file://{}", remote.display());
        git(&workspace, &["config", &decoy, &fixture_url]);
        fs::write(
            workspace.join(".git/FETCH_HEAD"),
            format!("{base}\tnot-for-merge\tCate fixture sentinel\n"),
        )
        .unwrap();
        Self {
            _fixture: fixture,
            workspace,
            storage,
            publisher,
            remote,
            base,
        }
    }

    fn publish_head(&self, number: u32, bytes: &[u8]) -> String {
        fs::create_dir_all(self.publisher.join("nested")).unwrap();
        fs::write(self.publisher.join("nested/selected"), bytes).unwrap();
        git(&self.publisher, &["add", "--", "nested/selected"]);
        git(&self.publisher, &["commit", "-m", "pull request head"]);
        let destination = format!("HEAD:refs/pull/{number}/head");
        git(
            &self.publisher,
            &[
                "push",
                "--force",
                self.remote.to_str().unwrap(),
                &destination,
            ],
        );
        git(&self.publisher, &["rev-parse", "HEAD"])
    }

    fn git_state(&self) -> GitState {
        GitState {
            config: fs::read(self.workspace.join(".git/config")).unwrap(),
            refs: git(&self.workspace, &["show-ref"]),
            fetch_head: fs::read(self.workspace.join(".git/FETCH_HEAD")).unwrap(),
        }
    }

    fn assert_git_state(&self, expected: &GitState, created_branches: &[(&str, &str)]) {
        let current = self.git_state();
        assert_eq!(current.config, expected.config);
        let mut refs: Vec<_> = expected.refs.lines().map(str::to_owned).collect();
        refs.extend(
            created_branches
                .iter()
                .map(|(branch, head)| format!("{head} refs/heads/{branch}")),
        );
        refs.sort_unstable();
        let mut actual: Vec<_> = current.refs.lines().map(str::to_owned).collect();
        actual.sort_unstable();
        assert_eq!(actual, refs);
        assert_eq!(current.fetch_head, expected.fetch_head);
        assert_eq!(
            fs::read(self.workspace.join("base")).unwrap(),
            b"workspace base\n"
        );
        assert!(
            git(
                &self.workspace,
                &["status", "--porcelain", "--untracked-files=no"]
            )
            .is_empty()
        );
    }

    fn has_object(&self, head: &str) -> bool {
        let repo = gix::open_opts(&self.workspace, gix::open::Options::isolated()).unwrap();
        let head = gix::ObjectId::from_hex(head.as_bytes()).unwrap();
        repo.find_object(head).is_ok()
    }

    fn checkout(
        &self,
        name: &str,
        number: u32,
        head: &str,
    ) -> Result<(LinkedWorktree, Option<PublishedWorktree>), RpcError> {
        let proof = crate::repository::pull_request::fixture_proof("owner/project", number, head);
        create_pull_request_from_remote(
            &self.workspace,
            &self.storage,
            name,
            proof,
            &AtomicBool::new(false),
            directory_id(&self.workspace).unwrap(),
            &self.remote,
        )
    }
}

#[test]
fn missing_pull_request_head_is_fetched_and_checked_out_exactly() {
    let fixture = PullRequestRemote::new();
    let parent = fixture.publish_head(47, b"earlier pull request contents\n");
    let head = fixture.publish_head(47, b"selected pull request contents\n");
    assert!(!fixture.has_object(&parent));
    assert!(!fixture.has_object(&head));
    let before = fixture.git_state();

    let (linked, publication) = fixture.checkout("pr-47", 47, &head).unwrap();
    let (id, record, archived) = publication
        .unwrap()
        .into_document_record(&cate_model::Document::default());
    assert!(!archived);
    assert_eq!(record.pr_number, Some(47));
    let checkout = Path::new(&record.path);
    assert_eq!(checkout, fixture.workspace.join(MANAGED_ROOT).join("pr-47"));
    assert_eq!(git(checkout, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(checkout, &["rev-parse", "HEAD^1"]), parent);
    assert_eq!(git(checkout, &["rev-parse", "HEAD~2"]), fixture.base);
    assert_eq!(
        git(checkout, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "cate-pr-47"
    );
    assert_eq!(
        fs::read(checkout.join("nested/selected")).unwrap(),
        b"selected pull request contents\n"
    );

    let (retry, publication) = fixture.checkout("pr-47", 47, &head).unwrap();
    assert_eq!(retry, linked);
    assert_eq!(
        publication
            .unwrap()
            .into_document_record(&cate_model::Document::default()),
        (id, record, false)
    );
    fixture.assert_git_state(&before, &[("cate-pr-47", &head)]);
}

#[test]
fn pull_request_checkout_uses_a_fresh_branch_for_each_generation() {
    let fixture = PullRequestRemote::new();
    git(&fixture.workspace, &["branch", "cate-pr-47", &fixture.base]);
    let before = fixture.git_state();

    let first_head = fixture.publish_head(47, b"first selected head\n");
    let (first_linked, first_publication) =
        fixture.checkout("pr-47-first", 47, &first_head).unwrap();
    let (first_id, first, _) = first_publication
        .unwrap()
        .into_document_record(&cate_model::Document::default());
    assert_eq!(first.pr_number, Some(47));
    assert_eq!(
        git(Path::new(&first.path), &["symbolic-ref", "--short", "HEAD"]),
        "cate-pr-47-2"
    );

    let (retry, publication) = fixture.checkout("pr-47-first", 47, &first_head).unwrap();
    assert_eq!(retry, first_linked);
    assert_eq!(
        publication
            .unwrap()
            .into_document_record(&cate_model::Document::default()),
        (first_id.clone(), first, false)
    );

    let second_head = fixture.publish_head(47, b"second selected head\n");
    let (_, second_publication) = fixture.checkout("pr-47-second", 47, &second_head).unwrap();
    let (second_id, second, _) = second_publication
        .unwrap()
        .into_document_record(&cate_model::Document::default());
    assert_ne!(first_id, second_id);
    assert_eq!(second.pr_number, Some(47));
    assert_eq!(
        git(
            Path::new(&second.path),
            &["symbolic-ref", "--short", "HEAD"]
        ),
        "cate-pr-47-3"
    );

    fixture.assert_git_state(
        &before,
        &[
            ("cate-pr-47-2", &first_head),
            ("cate-pr-47-3", &second_head),
        ],
    );
}

#[test]
fn moved_pull_request_head_is_rejected_before_publication() {
    let fixture = PullRequestRemote::new();
    let selected = fixture.publish_head(47, b"selected pull request contents\n");
    let moved = fixture.publish_head(47, b"later pull request contents\n");
    assert_ne!(selected, moved);
    assert!(!fixture.has_object(&selected));
    assert!(!fixture.has_object(&moved));
    let before = fixture.git_state();

    let error = fixture
        .checkout("pr-47", 47, &selected)
        .err()
        .expect("a different advertised head must not be published");
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert!(!fixture.workspace.join(MANAGED_ROOT).join("pr-47").exists());
    assert!(!fixture.workspace.join(".git/worktrees/pr-47").exists());
    assert!(
        load_creations(&fixture.storage)
            .unwrap()
            .1
            .intents
            .is_empty()
    );
    assert_eq!(fs::read_dir(&fixture.storage).unwrap().count(), 0);
    assert!(!fixture.has_object(&selected));
    assert!(!fixture.has_object(&moved));
    fixture.assert_git_state(&before, &[]);
}

#[test]
fn failed_native_pull_request_checkout_cleans_its_stage_and_allows_a_fresh_selection() {
    let fixture = PullRequestRemote::new();
    // A Git tree can contain a component longer than the fixture filesystem
    // accepts. Put it in the index directly so only native checkout fails.
    let overlong_name = "z".repeat(256);
    let blob = git(&fixture.publisher, &["rev-parse", "HEAD:base"]);
    git(
        &fixture.publisher,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},{overlong_name}"),
        ],
    );
    let bad_head = fixture.publish_head(47, b"selected pull request contents\n");
    let before = fixture.git_state();
    assert!(!fixture.has_object(&bad_head));

    let error = fixture
        .checkout("pr-47", 47, &bad_head)
        .err()
        .expect("native Git must fail materializing the selected commit");
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert_eq!(error.message, "Could not check out PR #47 into a worktree");
    let checkout = fixture.workspace.join(MANAGED_ROOT).join("pr-47");
    assert!(!checkout.exists());
    assert!(!fixture.workspace.join(".git/worktrees/pr-47").exists());
    assert!(
        !fixture
            .workspace
            .join(".git/refs/heads/cate-pr-47.lock")
            .exists()
    );
    assert!(
        load_creations(&fixture.storage)
            .unwrap()
            .1
            .intents
            .is_empty()
    );
    assert_eq!(fs::read_dir(&fixture.storage).unwrap().count(), 0);
    assert!(!fixture.has_object(&bad_head));
    fixture.assert_git_state(&before, &[]);

    git(
        &fixture.publisher,
        &["update-index", "--force-remove", "--", &overlong_name],
    );
    let corrected_head = fixture.publish_head(47, b"corrected pull request contents\n");
    let (_, publication) = fixture.checkout("pr-47", 47, &corrected_head).unwrap();
    let (_, record, archived) = publication
        .unwrap()
        .into_document_record(&cate_model::Document::default());
    assert!(!archived);
    assert_eq!(record.pr_number, Some(47));
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), corrected_head);
    assert_eq!(
        fs::read(checkout.join("nested/selected")).unwrap(),
        b"corrected pull request contents\n"
    );
    fixture.assert_git_state(&before, &[("cate-pr-47", &corrected_head)]);
}

#[tokio::test]
async fn the_owned_pull_request_checkout_keeps_its_number_in_the_shared_document() {
    let fixture = PullRequestRemote::new();
    let head = fixture.publish_head(9, b"private PR nine\n");
    let (checked_out, publication) = fixture.checkout("pr-9", 9, &head).unwrap();
    let runtime_data = TestRun::new_in(Path::new("/tmp")).unwrap();
    let config =
        crate::EngineConfig::new(&fixture.workspace, &runtime_data.root().join("d")).unwrap();
    let owner = config
        .acquire_local_endpoint()
        .unwrap()
        .start_document(Arc::new(crate::PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap();
    let handle = &owner.handle;
    let reservation = handle.reserve_worktree_bindings().await.unwrap();
    let id = handle
        .publish_worktree(reservation, publication.unwrap())
        .await
        .unwrap();
    let confirmed = handle.snapshot().await.unwrap();
    let worktree = &confirmed.document.worktrees[&id];
    assert_eq!(worktree.pr_number, Some(9));
    assert_eq!(worktree.status, WorktreeStatus::Ready);
    assert_eq!(
        checked_out.checkout,
        cate_protocol::repository_rpc::LinkedCheckout::Ready {
            path: cate_protocol::file_rpc::FilePath::Utf8(worktree.path.clone()),
        }
    );
    let checkout = Path::new(&worktree.path);
    assert_eq!(git(checkout, &["rev-parse", "HEAD"]), head);
    let params = serde_json::json!({"path": worktree.path, "branch": "cate-pr-9"});
    let legacy_create = cate_protocol::repository_rpc::Call::decode("vcs.createPr", params);
    assert!(matches!(legacy_create, Err(error) if error.code == RpcErrorCode::MethodNotFound));
    assert_eq!(
        handle.snapshot().await.unwrap().document,
        confirmed.document
    );
    handle.shutdown().await.unwrap();
    owner.task.await.unwrap().unwrap();
}
