//! Settings → Passwords: the runtime's saved Browser logins for one workspace
//! attachment. Lists show origins and usernames only. A password is fetched
//! only after the person confirms the reveal of that one login, and is
//! dropped when hidden, on another action or when the connection closes.
use crate::BrowserDataFailure;
use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    browser_password_rpc::{self as rpc, SavedLogin},
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Operation {
    List,
    Reveal(SavedLogin),
    Delete(SavedLogin),
}

/// What the page shows for its saved logins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedLogins {
    Loading,
    /// The runtime keeps no saved passwords (no vault was composed).
    Unavailable,
    Failed(BrowserDataFailure),
    Ready(Vec<SavedLogin>),
}

/// One request at a time on the current attachment. Unresolved deletes are
/// never replayed after a reconnect.
pub struct SavedPasswords {
    attached: bool,
    next: u64,
    queued: Option<Operation>,
    pending: Option<(u64, Operation)>,
    list_wanted: bool,
    logins: SavedLogins,
    confirming: Option<SavedLogin>,
    revealed: Option<(SavedLogin, String)>,
    failure: Option<BrowserDataFailure>,
    cancellations: Vec<u64>,
}

impl Default for SavedPasswords {
    fn default() -> Self {
        Self {
            attached: false,
            next: 0,
            queued: None,
            pending: None,
            list_wanted: false,
            logins: SavedLogins::Loading,
            confirming: None,
            revealed: None,
            failure: None,
            cancellations: Vec::new(),
        }
    }
}

impl SavedPasswords {
    /// Start on a live attachment with a fresh list.
    pub fn attach(&mut self) {
        self.connection_lost();
        self.attached = true;
        self.list_wanted = true;
    }

    pub fn connection_lost(&mut self) {
        self.attached = false;
        self.logins = SavedLogins::Loading;
        self.confirming = None;
        self.revealed = None;
        self.list_wanted = false;
        self.cancellations.clear();
        let unresolved = match self.pending.take() {
            Some((_, Operation::List)) | None => None,
            Some((_, _)) => Some(BrowserDataFailure::Unknown),
        };
        let unsent = match self.queued.take() {
            Some(Operation::List) | None => None,
            Some(_) => Some(BrowserDataFailure::NotSent),
        };
        if let Some(failure) = unresolved.or(unsent) {
            self.failure = Some(failure);
        }
    }

    pub fn logins(&self) -> &SavedLogins {
        &self.logins
    }

    /// The login whose reveal waits for the person's confirmation.
    pub fn confirming(&self) -> Option<&SavedLogin> {
        self.confirming.as_ref()
    }

    pub fn revealed(&self) -> Option<(&SavedLogin, &str)> {
        self.revealed
            .as_ref()
            .map(|(login, password)| (login, password.as_str()))
    }

    pub fn failure(&self) -> Option<&BrowserDataFailure> {
        self.failure.as_ref()
    }

    pub fn busy(&self) -> bool {
        self.queued.is_some() || self.pending.is_some()
    }

    pub fn refresh(&mut self) -> bool {
        if !self.attached {
            return false;
        }
        self.list_wanted = true;
        true
    }

    /// Ask to reveal one listed login. Nothing is fetched until
    /// [`Self::confirm_reveal`].
    pub fn ask_reveal(&mut self, login: SavedLogin) -> bool {
        if !self.attached || self.busy() || !self.listed(&login) {
            return false;
        }
        self.revealed = None;
        self.confirming = Some(login);
        true
    }

    pub fn cancel_reveal(&mut self) {
        self.confirming = None;
    }

    pub fn confirm_reveal(&mut self) -> bool {
        let Some(login) = self.confirming.take() else {
            return false;
        };
        if !self.attached || self.busy() {
            return false;
        }
        self.failure = None;
        self.queued = Some(Operation::Reveal(login));
        true
    }

    pub fn hide(&mut self) {
        self.revealed = None;
    }

    pub fn delete(&mut self, login: SavedLogin) -> bool {
        if !self.attached || self.busy() || !self.listed(&login) {
            return false;
        }
        self.confirming = None;
        self.revealed = None;
        self.failure = None;
        self.queued = Some(Operation::Delete(login));
        true
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancellations.pop() {
            return Some(Message::Cancel { id });
        }
        if !self.attached || self.pending.is_some() {
            return None;
        }
        let operation = match self.queued.take() {
            Some(operation) => operation,
            None if self.list_wanted => {
                self.list_wanted = false;
                Operation::List
            }
            None => return None,
        };
        let id = self.next.checked_add(1)?;
        let message = match &operation {
            Operation::List => rpc::List::request(id, &()),
            Operation::Reveal(login) => rpc::Reveal::request(id, login),
            Operation::Delete(login) => rpc::Delete::request(id, login),
        };
        let Ok(message) = message else {
            self.failure = Some(BrowserDataFailure::NotSent);
            return None;
        };
        self.next = id;
        self.pending = Some((id, operation));
        Some(message)
    }

    pub fn receive(&mut self, id: u64, reply: Reply) {
        let Some(operation) = self.take_pending(id) else {
            return;
        };
        match operation {
            Operation::List => {
                self.logins = match reply {
                    Reply::Error(error) if error.code == RpcErrorCode::MethodNotFound => {
                        SavedLogins::Unavailable
                    }
                    Reply::Error(error) => SavedLogins::Failed(BrowserDataFailure::Remote(error)),
                    Reply::Ok(value) => match rpc::List::decode_output(value) {
                        Ok(logins) if logins.iter().all(SavedLogin::valid) => {
                            SavedLogins::Ready(logins)
                        }
                        _ => SavedLogins::Failed(BrowserDataFailure::InvalidReply),
                    },
                };
                if let Some((login, _)) = &self.revealed
                    && !self.listed(login)
                {
                    self.revealed = None;
                }
            }
            Operation::Reveal(login) => match reply {
                Reply::Ok(value) => match rpc::Reveal::decode_output(value) {
                    Ok(Some(revealed)) => self.revealed = Some((login, revealed.password)),
                    // Removed elsewhere since the list was read.
                    Ok(None) => self.list_wanted = true,
                    Err(_) => self.failure = Some(BrowserDataFailure::InvalidReply),
                },
                Reply::Error(error) => self.failure = Some(BrowserDataFailure::Remote(error)),
            },
            Operation::Delete(_) => {
                match reply {
                    Reply::Ok(value) => {
                        if rpc::Delete::decode_output(value).is_err() {
                            self.failure = Some(BrowserDataFailure::InvalidReply);
                        }
                    }
                    Reply::Error(error) => self.failure = Some(BrowserDataFailure::Remote(error)),
                }
                self.list_wanted = true;
            }
        }
    }

    pub fn request_expired(&mut self, id: u64) {
        let Some(operation) = self.take_pending(id) else {
            return;
        };
        self.cancellations.push(id);
        match operation {
            Operation::List => {
                self.logins = SavedLogins::Failed(BrowserDataFailure::Unknown);
            }
            Operation::Reveal(_) | Operation::Delete(_) => {
                self.failure = Some(BrowserDataFailure::Unknown);
                self.list_wanted = true;
            }
        }
    }

    fn take_pending(&mut self, id: u64) -> Option<Operation> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            self.pending.take().map(|(_, operation)| operation)
        } else {
            None
        }
    }

    fn listed(&self, login: &SavedLogin) -> bool {
        matches!(&self.logins, SavedLogins::Ready(logins) if logins.contains(login))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{RpcError, browser_password_rpc::RevealedPassword};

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

    fn listed(saved: &mut SavedPasswords, logins: &[SavedLogin]) {
        let (id, call) = next(saved);
        assert!(matches!(call, rpc::Call::List(())));
        saved.receive(id, rpc::List::reply(&logins.to_vec()).unwrap());
    }

    #[test]
    fn a_password_is_fetched_only_after_confirmation_and_hidden_on_close() {
        let mut saved = SavedPasswords::default();
        assert!(saved.take_request().is_none());
        saved.attach();
        listed(&mut saved, &[login("me"), login("you")]);
        assert_eq!(
            saved.logins(),
            &SavedLogins::Ready(vec![login("me"), login("you")])
        );
        assert!(!saved.ask_reveal(login("stranger")));
        assert!(saved.ask_reveal(login("me")));
        assert_eq!(saved.confirming(), Some(&login("me")));
        assert!(saved.take_request().is_none(), "nothing before confirming");
        saved.cancel_reveal();
        assert!(!saved.confirm_reveal());
        assert!(saved.take_request().is_none());

        assert!(saved.ask_reveal(login("me")));
        assert!(saved.confirm_reveal());
        let (id, call) = next(&mut saved);
        assert!(matches!(call, rpc::Call::Reveal(target) if target == login("me")));
        saved.receive(
            id,
            rpc::Reveal::reply(&Some(RevealedPassword {
                password: "fixture".into(),
            }))
            .unwrap(),
        );
        assert_eq!(saved.revealed(), Some((&login("me"), "fixture")));
        saved.hide();
        assert!(saved.revealed().is_none());

        assert!(saved.ask_reveal(login("you")));
        assert!(saved.confirm_reveal());
        let (id, _) = next(&mut saved);
        saved.receive(
            id,
            rpc::Reveal::reply(&Some(RevealedPassword {
                password: "other".into(),
            }))
            .unwrap(),
        );
        saved.connection_lost();
        assert!(saved.revealed().is_none());
        assert_eq!(saved.logins(), &SavedLogins::Loading);
    }

    #[test]
    fn delete_refreshes_the_list_and_is_not_replayed_after_reconnect() {
        let mut saved = SavedPasswords::default();
        saved.attach();
        listed(&mut saved, &[login("me"), login("you")]);
        assert!(saved.delete(login("me")));
        assert!(!saved.delete(login("you")), "one action at a time");
        let (id, call) = next(&mut saved);
        assert!(matches!(call, rpc::Call::Delete(target) if target == login("me")));
        saved.receive(id, rpc::Delete::reply(&true).unwrap());
        assert!(saved.failure().is_none());
        listed(&mut saved, &[login("you")]);
        assert_eq!(saved.logins(), &SavedLogins::Ready(vec![login("you")]));

        assert!(saved.delete(login("you")));
        let (stale, _) = next(&mut saved);
        saved.connection_lost();
        assert_eq!(saved.failure(), Some(&BrowserDataFailure::Unknown));
        saved.attach();
        saved.receive(stale, rpc::Delete::reply(&true).unwrap());
        let (_, call) = next(&mut saved);
        assert!(
            matches!(call, rpc::Call::List(())),
            "the delete is not resent"
        );
    }

    #[test]
    fn a_runtime_without_saved_passwords_is_unavailable_not_empty() {
        let mut saved = SavedPasswords::default();
        saved.attach();
        let (id, _) = next(&mut saved);
        saved.receive(
            id,
            Reply::Error(RpcError {
                code: RpcErrorCode::MethodNotFound,
                message: "saved passwords are not configured on this runtime".into(),
            }),
        );
        assert_eq!(saved.logins(), &SavedLogins::Unavailable);

        saved.refresh();
        let (id, _) = next(&mut saved);
        saved.request_expired(id);
        assert_eq!(
            saved.logins(),
            &SavedLogins::Failed(BrowserDataFailure::Unknown)
        );
        assert!(
            matches!(saved.take_request(), Some(Message::Cancel { id: cancelled }) if cancelled == id)
        );
    }

    #[test]
    fn a_reveal_of_a_login_removed_elsewhere_relists() {
        let mut saved = SavedPasswords::default();
        saved.attach();
        listed(&mut saved, &[login("me")]);
        assert!(saved.ask_reveal(login("me")));
        assert!(saved.confirm_reveal());
        let (id, _) = next(&mut saved);
        saved.receive(id, rpc::Reveal::reply(&None).unwrap());
        assert!(saved.revealed().is_none());
        listed(&mut saved, &[]);
        assert_eq!(saved.logins(), &SavedLogins::Ready(vec![]));
    }
}
