//! The Browser's Passwords tab: the logins the shown workspace's runtime
//! keeps. Rows show origins and usernames. Saving and filling from pages are
//! not here.

use super::{design, worker::Request};
use cate_client::{BrowserDataFailure, SavedLogins, SavedPasswords};
use cate_desktop::{DesktopWorkspace, LocalReconnectSession};
use cate_protocol::browser_password_rpc::SavedLogin;
use gpui_kit::{
    AnyElement, App, IntoElement, Role,
    base::Disableable,
    component::{Sizable, button::Button},
    div,
    prelude::*,
};
use tokio::sync::mpsc::Sender;

const LOADING: &str = "Loading saved passwords…";
const UNAVAILABLE: &str = "Saved passwords are unavailable: this computer keeps no password store.";
const READ_ERROR: &str = "Could not read saved passwords.";
const EMPTY: &str = "No saved passwords.";

#[derive(Clone)]
pub(super) enum SavedPasswordsIntent {
    /// Whether a Passwords tab shows.
    SetOpen(bool),
    Refresh,
    Delete(SavedLogin),
}

#[derive(Clone, PartialEq)]
pub(super) struct SavedPasswordsScreen {
    pub(super) open: bool,
    logins: SavedLogins,
    failure: Option<BrowserDataFailure>,
    busy: bool,
}

impl Default for SavedPasswordsScreen {
    fn default() -> Self {
        Self {
            open: false,
            logins: SavedLogins::Loading,
            failure: None,
            busy: false,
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

    pub(super) fn act(
        &mut self,
        mut client: Option<&mut LocalReconnectSession>,
        intent: SavedPasswordsIntent,
    ) {
        if let SavedPasswordsIntent::SetOpen(open) = intent {
            self.screen.open = open;
        } else if self.screen.open
            && let Some(saved) = client
                .as_deref_mut()
                .and_then(LocalReconnectSession::saved_passwords_mut)
        {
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
        self.screen = match saved {
            Some(saved) => SavedPasswordsScreen {
                open,
                logins: saved.logins().clone(),
                failure: saved.failure().cloned(),
                busy: saved.busy(),
            },
            None => SavedPasswordsScreen {
                open,
                ..SavedPasswordsScreen::default()
            },
        };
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
    }
}

fn failure_text(failure: &BrowserDataFailure) -> &'static str {
    match failure {
        BrowserDataFailure::Remote(_) => "The computer refused the request.",
        BrowserDataFailure::InvalidReply => "The computer sent an invalid reply.",
        BrowserDataFailure::Cancelled | BrowserDataFailure::NotSent => "The request was not sent.",
        BrowserDataFailure::Unknown => {
            "The connection closed before the computer answered. Check the list."
        }
    }
}

fn action(
    id: impl Into<gpui_kit::ElementId>,
    label: &'static str,
    disabled: bool,
    requests: &Sender<Request>,
    folder: &DesktopWorkspace,
    intent: SavedPasswordsIntent,
) -> Button {
    let (requests, folder) = (requests.clone(), folder.clone());
    Button::new(id)
        .small()
        .label(label)
        .disabled(disabled)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = requests.try_send(Request::SavedPasswords {
                folder: folder.clone(),
                intent: intent.clone(),
            });
        })
}

/// The Passwords tab inside a Browser panel.
pub(super) fn render(
    screen: &SavedPasswordsScreen,
    requests: &Sender<Request>,
    folder: &DesktopWorkspace,
    cx: &App,
) -> AnyElement {
    let page = div()
        .id("browser-passwords")
        .role(Role::Group)
        .aria_label("Passwords")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_4()
        .flex()
        .flex_col()
        .gap_2();
    let logins = match &screen.logins {
        SavedLogins::Loading => {
            return page
                .child(div().text_sm().child(LOADING))
                .into_any_element();
        }
        SavedLogins::Unavailable => {
            return page
                .child(div().text_sm().child(UNAVAILABLE))
                .into_any_element();
        }
        SavedLogins::Failed(_) => {
            return page
                .child(div().text_sm().child(READ_ERROR))
                .child(action(
                    "saved-passwords-retry",
                    "Retry",
                    screen.busy,
                    requests,
                    folder,
                    SavedPasswordsIntent::Refresh,
                ))
                .into_any_element();
        }
        SavedLogins::Ready(logins) => logins,
    };
    let page = page
        .when_some(screen.failure.as_ref(), |page, failure| {
            page.child(div().text_sm().child(failure_text(failure)))
        })
        .when(logins.is_empty(), |page| {
            page.child(div().text_sm().child(EMPTY))
        });
    let rows = logins.iter().enumerate().map(|(index, login)| {
        let controls = div().flex().items_center().gap_2();
        let controls = controls.child(action(
            ("saved-password-delete", index),
            "Delete",
            screen.busy,
            requests,
            folder,
            SavedPasswordsIntent::Delete(login.clone()),
        ));
        design::setting_row(
            login.origin.clone(),
            Some(login.username.clone().into()),
            controls,
            cx,
        )
    });
    page.children(rows).into_any_element()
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

    /// An open page over an attached session that listed `logins`.
    fn page(logins: &[SavedLogin]) -> (SavedPasswordsOwner, SavedPasswords) {
        let mut owner = SavedPasswordsOwner::default();
        owner.screen.open = true;
        let mut saved = SavedPasswords::default();
        saved.attach();
        let (id, _) = next(&mut saved);
        saved.receive(id, rpc::List::reply(&logins.to_vec()).unwrap());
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
