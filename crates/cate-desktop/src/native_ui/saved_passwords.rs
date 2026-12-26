//! The logins the shown workspace's runtime keeps for its Browser, and the
//! sites it never asks about. The Browser's Passwords tab shows them.

use super::chrome_import::{Chrome, ChromeProfile};
use cate_client::{BrowserDataFailure, SavedLogins, SavedPasswords, SavedPasswordsNews};
use cate_desktop::LocalReconnectSession;
use cate_protocol::browser_password_rpc::{LoginDraft, SavedLogin};

#[derive(Clone)]
pub(super) enum SavedPasswordsIntent {
    /// Whether a Passwords tab shows.
    SetOpen(bool),
    Refresh,
    Delete(SavedLogin),
    /// Adds a login, or changes the one it replaces.
    Save(LoginDraft, Option<SavedLogin>),
    DeleteAll,
    /// The logins read from Chrome, and whether from an export file.
    Import(Vec<LoginDraft>, u32, bool),
    /// Ask about this site again.
    Allow(String),
}

#[derive(Clone, PartialEq)]
pub(super) struct SavedPasswordsScreen {
    pub(super) open: bool,
    pub(super) logins: SavedLogins,
    pub(super) failure: Option<BrowserDataFailure>,
    pub(super) busy: bool,
    pub(super) never: Vec<String>,
    pub(super) news: Option<SavedPasswordsNews>,
    pub(super) profiles: Vec<ChromeProfile>,
    /// The last import was of an export file, which holds plain passwords.
    pub(super) exported: bool,
    /// The runtime is on this computer, where passwords are added.
    pub(super) here: bool,
}

impl Default for SavedPasswordsScreen {
    fn default() -> Self {
        Self {
            open: false,
            logins: SavedLogins::Loading,
            failure: None,
            busy: false,
            never: Vec::new(),
            news: None,
            profiles: Vec::new(),
            exported: false,
            here: true,
        }
    }
}

/// Opens the session's saved passwords while the page is open and mirrors
/// them for the view.
#[derive(Default)]
pub(super) struct SavedPasswordsOwner {
    screen: SavedPasswordsScreen,
}

impl SavedPasswordsOwner {
    pub(super) fn screen(&self) -> &SavedPasswordsScreen {
        &self.screen
    }

    pub(super) fn runtime_is_here(&mut self, here: bool) {
        self.screen.here = here;
    }

    pub(super) fn act(
        &mut self,
        mut client: Option<&mut LocalReconnectSession>,
        intent: SavedPasswordsIntent,
    ) {
        if let SavedPasswordsIntent::SetOpen(open) = intent {
            self.screen.open = open;
            self.screen.profiles = open
                .then(Chrome::here)
                .flatten()
                .map(|chrome| chrome.profiles())
                .unwrap_or_default();
        } else if self.screen.open
            && let Some(saved) = client
                .as_deref_mut()
                .and_then(LocalReconnectSession::saved_passwords_mut)
        {
            if let SavedPasswordsIntent::Import(_, _, exported) = &intent {
                self.screen.exported = *exported;
            }
            apply(saved, intent);
        }
        self.reconcile(client);
    }

    pub(super) fn reconcile(&mut self, client: Option<&mut LocalReconnectSession>) {
        let saved = client.and_then(|client| {
            if self.screen.open {
                client.open_saved_passwords();
            } else {
                client.close_saved_passwords();
            }
            client.saved_passwords()
        });
        self.publish(saved);
    }

    fn publish(&mut self, saved: Option<&SavedPasswords>) {
        let open = self.screen.open;
        let kept = std::mem::take(&mut self.screen);
        self.screen = SavedPasswordsScreen {
            open,
            profiles: kept.profiles,
            exported: kept.exported,
            here: kept.here,
            ..SavedPasswordsScreen::default()
        };
        if let Some(saved) = saved {
            self.screen.logins = saved.logins().clone();
            self.screen.failure = saved.failure().cloned();
            self.screen.busy = saved.busy();
            self.screen.never = saved.never().to_vec();
            self.screen.news = saved.news();
        }
    }
}

fn apply(saved: &mut SavedPasswords, intent: SavedPasswordsIntent) {
    match intent {
        SavedPasswordsIntent::SetOpen(_) => {}
        SavedPasswordsIntent::Refresh => {
            saved.refresh();
        }
        SavedPasswordsIntent::Delete(login) => {
            saved.delete(login);
        }
        SavedPasswordsIntent::Save(draft, replaces) => {
            saved.save(draft, replaces);
        }
        SavedPasswordsIntent::DeleteAll => {
            saved.clear();
        }
        SavedPasswordsIntent::Allow(origin) => {
            saved.allow(origin);
        }
        SavedPasswordsIntent::Import(logins, skipped, _) => {
            saved.import(logins, skipped);
        }
    }
}

pub(super) fn failure_text(failure: &BrowserDataFailure) -> &'static str {
    match failure {
        BrowserDataFailure::Remote(_) => "The computer refused the request.",
        BrowserDataFailure::InvalidReply => "The computer sent an invalid reply.",
        BrowserDataFailure::Cancelled | BrowserDataFailure::NotSent => "The request was not sent.",
        BrowserDataFailure::Unknown => {
            "The connection closed before the computer answered. Check the list."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{
        Message, Reply, RpcError, RpcErrorCode, RpcMethod, browser_password_rpc as rpc,
    };

    fn login(username: &str) -> SavedLogin {
        SavedLogin {
            origin: "https://example.test".into(),
            username: username.into(),
        }
    }

    fn next(saved: &mut SavedPasswords) -> (u64, rpc::Call) {
        let Some(Message::Request { id, method, params }) = saved.take_request() else {
            panic!("expected a request");
        };
        (id, rpc::Call::decode(&method, params).unwrap())
    }

    fn never_listed(saved: &mut SavedPasswords) {
        let (id, call) = next(saved);
        assert!(matches!(call, rpc::Call::NeverList(())));
        saved.receive(id, rpc::NeverList::reply(&Vec::new()).unwrap());
    }

    /// An open page over an attached session that listed `logins`.
    fn page(logins: &[SavedLogin]) -> (SavedPasswordsOwner, SavedPasswords) {
        let mut owner = SavedPasswordsOwner::default();
        owner.screen.open = true;
        let mut saved = SavedPasswords::default();
        saved.attach();
        let (id, _) = next(&mut saved);
        saved.receive(id, rpc::List::reply(&logins.to_vec()).unwrap());
        never_listed(&mut saved);
        owner.publish(Some(&saved));
        (owner, saved)
    }

    #[test]
    fn the_page_lists_logins_and_closing_it_drops_them() {
        let (mut owner, _saved) = page(&[login("me"), login("you")]);
        assert_eq!(
            owner.screen().logins,
            SavedLogins::Ready(vec![login("me"), login("you")])
        );
        // Closing the page (the session drops its list) shows nothing.
        owner.screen.open = false;
        owner.publish(None);
        assert_eq!(owner.screen().logins, SavedLogins::Loading);
    }

    #[test]
    fn delete_relists_and_a_refused_delete_says_so() {
        let (mut owner, mut saved) = page(&[login("me"), login("you")]);
        apply(&mut saved, SavedPasswordsIntent::Delete(login("me")));
        let (id, call) = next(&mut saved);
        assert!(matches!(call, rpc::Call::Delete(target) if target == login("me")));
        saved.receive(id, rpc::Delete::reply(&true).unwrap());
        let (id, call) = next(&mut saved);
        assert!(matches!(call, rpc::Call::List(())));
        saved.receive(id, rpc::List::reply(&vec![login("you")]).unwrap());
        never_listed(&mut saved);
        owner.publish(Some(&saved));
        assert_eq!(
            owner.screen().logins,
            SavedLogins::Ready(vec![login("you")])
        );
        assert!(owner.screen().failure.is_none());

        apply(&mut saved, SavedPasswordsIntent::Delete(login("you")));
        let (id, _) = next(&mut saved);
        saved.receive(
            id,
            Reply::Error(RpcError {
                code: RpcErrorCode::Internal,
                message: "vault failed".into(),
            }),
        );
        owner.publish(Some(&saved));
        let failure = owner.screen().failure.as_ref().unwrap();
        assert_eq!(failure_text(failure), "The computer refused the request.");
    }

    #[test]
    fn the_password_page_distinguishes_waiting_failed_and_confirmed_empty_reads() {
        let mut owner = SavedPasswordsOwner::default();
        owner.screen.open = true;
        let mut saved = SavedPasswords::default();
        saved.attach();
        let (failed_id, first) = next(&mut saved);
        assert!(matches!(first, rpc::Call::List(())));
        owner.publish(Some(&saved));
        assert_eq!(owner.screen().logins, SavedLogins::Loading);
        assert!(owner.screen().failure.is_none());

        saved.receive(
            failed_id,
            Reply::Error(RpcError {
                code: RpcErrorCode::Gone,
                message: "runtime unavailable".into(),
            }),
        );
        owner.publish(Some(&saved));
        assert!(matches!(owner.screen().logins, SavedLogins::Failed(_)));

        apply(&mut saved, SavedPasswordsIntent::Refresh);
        let (retry_id, retry) = next(&mut saved);
        assert_ne!(retry_id, failed_id);
        assert!(matches!(retry, rpc::Call::List(())));
        owner.publish(Some(&saved));
        assert!(matches!(owner.screen().logins, SavedLogins::Failed(_)));
        assert!(owner.screen().busy);
        saved.receive(retry_id, rpc::List::reply(&Vec::new()).unwrap());
        never_listed(&mut saved);
        owner.publish(Some(&saved));
        assert_eq!(owner.screen().logins, SavedLogins::Ready(Vec::new()));
        assert!(owner.screen().failure.is_none());
    }

    #[test]
    fn a_runtime_without_a_vault_shows_unavailable_not_an_empty_list() {
        let mut owner = SavedPasswordsOwner::default();
        owner.screen.open = true;
        let mut saved = SavedPasswords::default();
        saved.attach();
        let (id, _) = next(&mut saved);
        saved.receive(
            id,
            Reply::Error(RpcError {
                code: RpcErrorCode::MethodNotFound,
                message: "saved passwords are not configured on this computer".into(),
            }),
        );
        owner.publish(Some(&saved));
        assert_eq!(owner.screen().logins, SavedLogins::Unavailable);
    }
}
