use super::{PROFILE, installed_fixture};
use cate_engine::{AgentLaunchProfile, read_codex_approval};
use cate_model::AgentApprovalMode;
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path};

/// Each case writes Codex's isolated user config (and optionally a trusted
/// project layer) and asks the pinned `codex app-server` how a permission
/// check resolves for the workspace, as Cate does when a Codex
/// `PermissionRequest` hook arrives.
#[tokio::test]
#[ignore = "requires an explicitly pinned macOS Codex executable and native sandbox access"]
async fn installed_codex_resolves_its_approval_configuration() {
    let (run, fixture, command) = installed_fixture().await;
    let root = run.root().canonicalize().unwrap();
    let workspace = command.get_current_dir().unwrap().to_owned();
    let environment: BTreeMap<String, String> = command
        .get_envs()
        .filter_map(|(key, value)| Some((key.to_str()?.to_owned(), value?.to_str()?.to_owned())))
        .collect();
    let user_file = Path::new(&environment["CODEX_HOME"]).join("config.toml");
    let base = fs::read_to_string(&user_file).unwrap();
    let sandbox = root.join("codex-approval.sb");
    fs::write(&sandbox, PROFILE).unwrap();
    let wrapper = root.join("codex-app-server");
    let executable = command.get_program().to_str().unwrap();
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexec /usr/bin/sandbox-exec -D 'root={}' -D 'endpoint=localhost:{}' -D 'executable={executable}' -f '{}' '{executable}' \"$@\"\n",
            root.display(),
            fixture.address().port(),
            sandbox.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o500)).unwrap();
    let profile = AgentLaunchProfile {
        executable: wrapper,
        environment,
        hook_bridge: None,
    };
    let project_file = workspace.join(".codex/config.toml");
    let trusted_project = format!(
        "\n[projects.{}]\ntrust_level = \"trusted\"\n",
        serde_json::to_string(&workspace).unwrap()
    );
    for (reviewer, policy, project, mode, detail) in [
        (
            "user",
            "on-request",
            None,
            AgentApprovalMode::Manual,
            "approvals_reviewer = user",
        ),
        (
            "auto_review",
            "on-request",
            None,
            AgentApprovalMode::Automatic,
            "approvals_reviewer = auto_review",
        ),
        (
            "guardian_subagent",
            "on-request",
            None,
            AgentApprovalMode::Automatic,
            "approvals_reviewer = ",
        ),
        (
            "user",
            "never",
            None,
            AgentApprovalMode::Automatic,
            "approval_policy = never",
        ),
        (
            "user",
            "on-request",
            Some("auto_review"),
            AgentApprovalMode::Automatic,
            "approvals_reviewer = auto_review",
        ),
    ] {
        fs::write(
            &user_file,
            format!(
                "approvals_reviewer = \"{reviewer}\"\napproval_policy = \"{policy}\"\n{base}{trusted_project}"
            ),
        )
        .unwrap();
        let origin = match project {
            Some(project) => {
                fs::create_dir_all(project_file.parent().unwrap()).unwrap();
                fs::write(
                    &project_file,
                    format!("approvals_reviewer = \"{project}\"\n"),
                )
                .unwrap();
                &project_file
            }
            None => {
                let _ = fs::remove_file(&project_file);
                &user_file
            }
        };
        let approval = read_codex_approval(&profile, &workspace).await;
        assert_eq!(
            approval.mode, mode,
            "reviewer={reviewer} policy={policy} project={project:?}: {}",
            approval.detail
        );
        assert!(
            approval
                .detail
                .starts_with(&format!("{}: {detail}", origin.display())),
            "reviewer={reviewer} policy={policy} project={project:?}: {}",
            approval.detail
        );
    }
    println!(
        "pinned Codex resolved manual, auto review, guardian review, never policy and a trusted project layer with their originating file and field"
    );
}
