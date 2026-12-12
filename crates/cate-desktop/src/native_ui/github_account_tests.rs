use super::{super::pull_requests::tests::FakeClient, *};

fn connection(status: GitHubConnectionStatus, account: Option<&str>) -> GitHubConnection {
    GitHubConnection {
        status,
        account: account.map(Into::into),
        version: Some("2.80.0".into()),
        message: account
            .is_none()
            .then(|| "Sign in to connect your GitHub account.".into()),
    }
}

#[test]
fn the_account_is_checked_when_the_page_shows_and_on_recheck() {
    let (mut account, mut client) = (GitHubAccount::default(), FakeClient::default());
    account.reconcile(&mut client);
    assert_eq!(client.connections, 0, "nothing is asked while it is hidden");

    account.act(GitHubAccountIntent::Watch(true));
    account.act(GitHubAccountIntent::Watch(true));
    account.reconcile(&mut client);
    account.reconcile(&mut client);
    assert_eq!(client.connections, 1);
    assert!(account.screen().checking && account.screen().connection.is_none());

    client.answer_connection(Ok(connection(
        GitHubConnectionStatus::Connected,
        Some("alice"),
    )));
    account.reconcile(&mut client);
    let shown = account.screen().connection.clone().unwrap();
    assert_eq!(status_text(&shown), "Authenticated as alice");
    assert!(!account.screen().checking);

    // The old answer stays while a new one is on its way.
    account.act(GitHubAccountIntent::Recheck);
    account.reconcile(&mut client);
    assert_eq!(client.connections, 2);
    assert!(account.screen().checking && account.screen().connection.is_some());
    client.answer_connection(Err(RpcErrorCode::DeadlineExceeded));
    account.reconcile(&mut client);
    let shown = account.screen().connection.clone().unwrap();
    assert_eq!(status_text(&shown), "Could not check GitHub. Try again.");

    account.act(GitHubAccountIntent::Watch(false));
    assert_eq!(**account.screen(), GitHubAccountScreen::default());
}

#[test]
fn a_check_lost_with_the_connection_is_asked_again() {
    let (mut account, mut client) = (GitHubAccount::default(), FakeClient::default());
    account.act(GitHubAccountIntent::Watch(true));
    account.reconcile(&mut client);
    client.asking = false;
    account.reconcile(&mut client);
    assert_eq!(client.connections, 2);
    assert!(account.screen().checking);
}

#[tokio::test(start_paused = true)]
async fn signing_in_checks_the_account_again_and_tells_the_list() {
    let (mut account, mut client) = (GitHubAccount::default(), FakeClient::default());
    account.act(GitHubAccountIntent::Watch(true));
    account.reconcile(&mut client);
    client.answer_connection(Ok(connection(GitHubConnectionStatus::SignedOut, None)));
    account.reconcile(&mut client);

    account.act(GitHubAccountIntent::SignIn);
    assert_eq!(
        sign_in_text(&account.screen().login),
        "Starting GitHub sign-in"
    );
    account.reconcile(&mut client);
    client.login = Some(Ok(GitHubLoginState {
        status: GitHubLoginStatus::Pending,
        code: Some("ABCD-1234".into()),
        message: None,
    }));
    assert!(!account.reconcile(&mut client));
    assert_eq!(
        sign_in_text(&account.screen().login),
        "Enter ABCD-1234 on GitHub to finish signing in."
    );

    tokio::time::advance(LOGIN_POLL).await;
    account.reconcile(&mut client);
    assert_eq!(
        client.logins,
        [GitHubLoginOperation::Start, GitHubLoginOperation::State]
    );
    client.login = Some(Ok(GitHubLoginState {
        status: GitHubLoginStatus::Complete,
        ..GitHubLoginState::default()
    }));
    assert!(account.reconcile(&mut client));
    assert_eq!(client.connections, 2);
    assert_eq!(account.deadline(), None);
}
