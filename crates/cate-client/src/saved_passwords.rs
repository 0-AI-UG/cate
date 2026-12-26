//! Settings → Passwords: the runtime's saved Browser logins for one workspace
//! attachment. Lists show origins and usernames only; no password reaches
//! the page.
use crate::BrowserDataFailure;
use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    browser_password_rpc::{
        self as rpc, ImportResult, LoginDraft, LoginPage, MAX_IMPORT_LOGINS, SaveDisposition,
        SavedLogin,
    },
};
use std::collections::VecDeque;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Operation {
    List,
    NeverList,
    Delete(SavedLogin),
    /// Saves a login and then removes the one it replaces.
    Save(LoginDraft, Option<SavedLogin>),
    /// With the result of the requests before.
    Import(Vec<LoginDraft>, ImportResult),
    Clear,
    Allow(String),
}

/// What became of the last change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedPasswordsNews {
    Saved,
    Updated,
    Imported { imported: u32, skipped: u32 },
    Cleared,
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
    queued: VecDeque<Operation>,
    pending: Option<(u64, Operation)>,
    list_wanted: bool,
    logins: SavedLogins,
    /// The sites the person never wants to be asked about.
    never: Vec<String>,
    news: Option<SavedPasswordsNews>,
    failure: Option<BrowserDataFailure>,
    cancellations: Vec<u64>,
}

impl Default for SavedPasswords {
    fn default() -> Self {
        Self {
            attached: false,
            next: 0,
            queued: VecDeque::new(),
            pending: None,
            list_wanted: false,
            logins: SavedLogins::Loading,
            never: Vec::new(),
            news: None,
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
        self.list_wanted = false;
        self.cancellations.clear();
        let unresolved = match self.pending.take() {
            Some((_, Operation::List | Operation::NeverList)) | None => None,
            Some((_, _)) => Some(BrowserDataFailure::Unknown),
        };
        let unsent = (!self.queued.is_empty()).then_some(BrowserDataFailure::NotSent);
        self.queued.clear();
        if let Some(failure) = unresolved.or(unsent) {
            self.failure = Some(failure);
        }
    }

    pub fn logins(&self) -> &SavedLogins {
        &self.logins
    }

    pub fn failure(&self) -> Option<&BrowserDataFailure> {
        self.failure.as_ref()
    }

    pub fn never(&self) -> &[String] {
        &self.never
    }

    pub fn news(&self) -> Option<SavedPasswordsNews> {
        self.news
    }

    /// A change is on its way.
    pub fn busy(&self) -> bool {
        !self.queued.is_empty() || self.pending.is_some()
    }

    pub fn refresh(&mut self) -> bool {
        if !self.attached {
            return false;
        }
        self.list_wanted = true;
        true
    }

    pub fn delete(&mut self, login: SavedLogin) -> bool {
        self.listed(&login) && self.change(Operation::Delete(login))
    }

    /// Adds a login, or with `replaces` changes a listed one.
    pub fn save(&mut self, draft: LoginDraft, replaces: Option<SavedLogin>) -> bool {
        replaces.as_ref().is_none_or(|login| self.listed(login))
            && self.change(Operation::Save(draft, replaces))
    }

    pub fn import(&mut self, mut logins: Vec<LoginDraft>, skipped: u32) -> bool {
        let first: Vec<_> = logins
            .drain(..logins.len().min(MAX_IMPORT_LOGINS))
            .collect();
        let so_far = ImportResult {
            imported: 0,
            skipped,
        };
        if !self.change(Operation::Import(first, so_far)) {
            return false;
        }
        while !logins.is_empty() {
            let next = logins.drain(..logins.len().min(MAX_IMPORT_LOGINS));
            self.queued
                .push_back(Operation::Import(next.collect(), ImportResult::default()));
        }
        true
    }

    pub fn clear(&mut self) -> bool {
        self.change(Operation::Clear)
    }

    /// Asks about logins of this site again.
    pub fn allow(&mut self, origin: String) -> bool {
        self.never.contains(&origin) && self.change(Operation::Allow(origin))
    }

    fn change(&mut self, operation: Operation) -> bool {
        if !self.attached || self.busy() {
            return false;
        }
        self.failure = None;
        self.news = None;
        self.queued.push_back(operation);
        true
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancellations.pop() {
            return Some(Message::Cancel { id });
        }
        if !self.attached || self.pending.is_some() {
            return None;
        }
        let operation = match self.queued.pop_front() {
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
            Operation::NeverList => rpc::NeverList::request(id, &()),
            Operation::Delete(login) => rpc::Delete::request(id, login),
            Operation::Save(draft, _) => rpc::Save::request(id, draft),
            Operation::Import(logins, _) => rpc::Import::request(id, logins),
            Operation::Clear => rpc::Clear::request(id, &()),
            Operation::Allow(url) => rpc::Allow::request(id, &LoginPage { url: url.clone() }),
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
                            self.queued.push_front(Operation::NeverList);
                            SavedLogins::Ready(logins)
                        }
                        _ => SavedLogins::Failed(BrowserDataFailure::InvalidReply),
                    },
                };
            }
            Operation::NeverList => {
                if let Some(never) = self.outcome::<rpc::NeverList>(reply) {
                    self.never = never;
                }
            }
            Operation::Delete(_) => {
                self.outcome::<rpc::Delete>(reply);
                self.list_wanted = true;
            }
            Operation::Save(_, replaces) => {
                if let Some(change) = self.outcome::<rpc::Save>(reply) {
                    let updated =
                        replaces.is_some() || change.disposition != SaveDisposition::Create;
                    self.news = Some(if updated {
                        SavedPasswordsNews::Updated
                    } else {
                        SavedPasswordsNews::Saved
                    });
                    if let Some(old) = replaces.filter(|old| *old != change.login) {
                        self.queued.push_back(Operation::Delete(old));
                    }
                }
                self.list_wanted = true;
            }
            Operation::Import(_, so_far) => {
                if let Some(result) = self.outcome::<rpc::Import>(reply) {
                    let total = ImportResult {
                        imported: so_far.imported.saturating_add(result.imported),
                        skipped: so_far.skipped.saturating_add(result.skipped),
                    };
                    if let Some(Operation::Import(_, next)) = self.queued.front_mut() {
                        *next = total;
                    } else {
                        self.news = Some(SavedPasswordsNews::Imported {
                            imported: total.imported,
                            skipped: total.skipped,
                        });
                    }
                } else {
                    self.queued.clear();
                }
                self.list_wanted = true;
            }
            Operation::Clear => {
                if self.outcome::<rpc::Clear>(reply).is_some() {
                    self.news = Some(SavedPasswordsNews::Cleared);
                }
                self.list_wanted = true;
            }
            Operation::Allow(_) => {
                self.outcome::<rpc::Allow>(reply);
                self.list_wanted = true;
            }
        }
    }

    /// The answer of a request, or `None` after recording why there is none.
    fn outcome<M: RpcMethod>(&mut self, reply: Reply) -> Option<M::Output> {
        let failure = match reply {
            Reply::Ok(value) => match M::decode_output(value) {
                Ok(output) => return Some(output),
                Err(_) => BrowserDataFailure::InvalidReply,
            },
            Reply::Error(error) => BrowserDataFailure::Remote(error),
        };
        self.failure = Some(failure);
        None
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
            _ => {
                self.failure = Some(BrowserDataFailure::Unknown);
                self.queued.clear();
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
    use cate_protocol::RpcError;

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
        let (id, call) = next(saved);
        assert!(matches!(call, rpc::Call::NeverList(())));
        saved.receive(id, rpc::NeverList::reply(&Vec::new()).unwrap());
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
                message: "saved passwords are not configured on this computer".into(),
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
    fn a_long_import_goes_in_parts_and_adds_up() {
        let mut saved = SavedPasswords::default();
        saved.attach();
        listed(&mut saved, &[]);
        let draft = LoginDraft {
            origin: "https://example.test".into(),
            username: "me".into(),
            password: "made-up".into(),
            username_element: String::new(),
            password_element: String::new(),
        };
        assert!(saved.import(vec![draft; MAX_IMPORT_LOGINS + 1], 2));
        for part in [MAX_IMPORT_LOGINS, 1] {
            let (id, call) = next(&mut saved);
            assert!(matches!(call, rpc::Call::Import(logins) if logins.len() == part));
            let result = ImportResult {
                imported: part as u32,
                skipped: 0,
            };
            saved.receive(id, rpc::Import::reply(&result).unwrap());
        }
        assert_eq!(
            saved.news(),
            Some(SavedPasswordsNews::Imported {
                imported: MAX_IMPORT_LOGINS as u32 + 1,
                skipped: 2
            })
        );
        listed(&mut saved, &[login("me")]);
        assert!(!saved.busy());
    }
}
