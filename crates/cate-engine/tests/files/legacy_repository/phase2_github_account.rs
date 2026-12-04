use super::*;
use serde_json::{Value, json};

async fn legacy_request(peer: &mut Peer, method: &str, params: Value) -> Reply {
    assert!(
        !cate_protocol::workspace_rpc::METHODS
            .iter()
            .any(|candidate| candidate.name == method),
        "configure an isolated GitHub owner fixture before exercising a registered account route"
    );
    peer.next += 1;
    peer.write
        .enqueue(&Frame::Control(Message::Request {
            id: peer.next,
            method: method.into(),
            params,
        }))
        .unwrap();
    peer.write.flush().await.unwrap();
    let (id, reply) = peer.receive().await;
    assert_eq!(id, peer.next);
    reply
}

async fn github_workspace() -> RepositoryFixture {
    let mut fixture = RepositoryFixture::start().await;
    git(
        fixture.root(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/fixture/project.git",
        ],
    );
    let status = fixture.status().await;
    assert!(status.repository_present && status.head.is_some());

    // Establish that a real GitHub request reaches its owner without an external lookup.
    rejected(
        fixture
            .peer
            .call::<repo::InspectPullRequest>(&repo::InspectPullRequestRequest {
                repository: "fixture/another-project".into(),
                number: 42,
            })
            .await,
        RpcErrorCode::Conflict,
    );
    fixture
}

#[test]
#[ignore = "gap: github-account-pull-request-list"]
fn trusted_repository_exposes_account_pull_request_listing() {
    run(async {
        let mut fixture = github_workspace().await;
        let reply = legacy_request(
            &mut fixture.peer,
            "vcs.pullRequests",
            json!({"refresh": true}),
        )
        .await;
        fixture.stop().await;
        assert!(
            matches!(&reply, Reply::Ok(_)),
            "account pull-request listing should produce a typed account status or grouped result: {reply:?}"
        );
    });
}

#[test]
#[ignore = "gap: github-runtime-account-connection"]
fn trusted_repository_exposes_account_and_version_independently() {
    run(async {
        let mut fixture = github_workspace().await;
        let reply = legacy_request(&mut fixture.peer, "vcs.githubConnection", Value::Null).await;
        fixture.stop().await;
        assert!(
            matches!(&reply, Reply::Ok(_)),
            "GitHub connection inspection should return account state independently: {reply:?}"
        );
    });
}

#[test]
#[ignore = "gap: github-runtime-device-login"]
fn trusted_github_device_login_is_scoped_to_its_requesting_connection() {
    run(async {
        let mut fixture = github_workspace().await;
        let mut bystander = Peer::open(&fixture.config, Some(41), false).await;
        let operation = "vcs.githubLogin";
        let initial =
            legacy_request(&mut bystander, operation, json!({"operation": "state"})).await;
        let start =
            legacy_request(&mut fixture.peer, operation, json!({"operation": "start"})).await;
        let cancel_other =
            legacy_request(&mut bystander, operation, json!({"operation": "cancel"})).await;
        let owner_state =
            legacy_request(&mut fixture.peer, operation, json!({"operation": "state"})).await;
        let cancel_owner =
            legacy_request(&mut fixture.peer, operation, json!({"operation": "cancel"})).await;
        drop(bystander);
        fixture.stop().await;

        assert!(
            matches!(&start, Reply::Ok(value) if value["status"] == "pending")
                && matches!(&initial, Reply::Ok(value) if value["status"] == "idle")
                && matches!(&cancel_other, Reply::Ok(value) if value["status"] == "idle")
                && matches!(&owner_state, Reply::Ok(value) if value["status"] == "pending")
                && matches!(&cancel_owner, Reply::Ok(value) if value["status"] == "idle"),
            "GitHub device login should publish and cancel a single connection's pending state: \
             initial {initial:?}, start {start:?}, other cancel {cancel_other:?}, \
             owner state {owner_state:?}, owner cancel {cancel_owner:?}"
        );
    });
}
