//! Workspace RPC over the injected saved password store. Transport admission
//! already limits `reveal` to clients on this host; `fill` answers only for a
//! page of the login's origin, `save` needs a client that shows pages and
//! `import` one that drives them. A runtime composed without a vault answers
//! every call with `MethodNotFound`.
use super::{CredentialInput, PasswordError, PasswordStore};
use cate_protocol::{
    ClientFeature, Reply, RpcError, RpcErrorCode, RpcMethod,
    browser_password_rpc::{
        self as rpc, FilledLogin, LoginDraft, MAX_IMPORT_LOGINS, RevealedPassword, SavedLoginChange,
    },
};
use cate_transport::RpcRequest;
use std::sync::Arc;
use zeroize::Zeroizing;

pub(crate) struct PasswordService {
    store: Option<Arc<PasswordStore>>,
    admitted: bool,
    drives_pages: bool,
    shows_pages: bool,
}

impl PasswordService {
    pub(crate) fn new(
        store: Option<Arc<PasswordStore>>,
        client: Option<&crate::LocalClient>,
    ) -> Self {
        Self {
            store,
            admitted: client.is_some(),
            drives_pages: client
                .is_some_and(|client| client.features().contains(&ClientFeature::PageDriver)),
            shows_pages: client.is_some_and(|client| {
                client.features().contains(&ClientFeature::PageDriver)
                    || client.features().contains(&ClientFeature::Webview)
            }),
        }
    }

    pub(crate) async fn call(&self, request: RpcRequest) -> Reply {
        if !self.admitted {
            return failure(RpcErrorCode::Unauthorized, "workspace client required");
        }
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(error) => return Reply::Error(error),
        };
        if matches!(call, rpc::Call::Save(_)) && !self.shows_pages {
            return failure(RpcErrorCode::Unauthorized, "saving needs a shown page");
        }
        if matches!(call, rpc::Call::Import(_)) && !self.drives_pages {
            return failure(RpcErrorCode::Unauthorized, "importing needs a page driver");
        }
        let Some(store) = self.store.clone() else {
            return failure(
                RpcErrorCode::MethodNotFound,
                "saved passwords are not configured on this runtime",
            );
        };
        tokio::task::spawn_blocking(move || dispatch(&store, call))
            .await
            .unwrap_or_else(|_| failure(RpcErrorCode::Internal, "saved password worker failed"))
    }
}

fn dispatch(store: &PasswordStore, call: rpc::Call) -> Reply {
    match call {
        rpc::Call::List(()) => encode::<rpc::List>(store.list()),
        rpc::Call::Lookup(page) => encode::<rpc::Lookup>(store.suggestions(&page.url)),
        rpc::Call::Delete(login) => encode::<rpc::Delete>(store.remove(&login)),
        rpc::Call::Reveal(login) => encode::<rpc::Reveal>(store.reveal(&login).map(|password| {
            password.map(|password| RevealedPassword {
                password: password.to_string(),
            })
        })),
        rpc::Call::Save(draft) => {
            encode::<rpc::Save>(store.save(&input(draft)).map(|saved| SavedLoginChange {
                disposition: saved.disposition,
                login: saved.credential,
            }))
        }
        rpc::Call::Fill(request) => {
            encode::<rpc::Fill>(store.for_fill(&request.login, &request.url).map(|filled| {
                filled.map(|filled| FilledLogin {
                    username: filled.username,
                    password: filled.password.to_string(),
                    username_element: filled.username_element,
                })
            }))
        }
        rpc::Call::Offer(draft) => encode::<rpc::Offer>(store.offer(&input(draft))),
        rpc::Call::Never(page) => encode::<rpc::Never>(store.never(&page.url)),
        rpc::Call::Allow(page) => encode::<rpc::Allow>(store.allow(&page.url)),
        rpc::Call::NeverList(()) => encode::<rpc::NeverList>(store.never_list()),
        rpc::Call::Clear(()) => encode::<rpc::Clear>(store.clear().map(|()| true)),
        rpc::Call::Import(drafts) => {
            if drafts.len() > MAX_IMPORT_LOGINS {
                return failure(RpcErrorCode::InvalidRequest, "too many logins at once");
            }
            let inputs: Vec<_> = drafts.into_iter().map(input).collect();
            encode::<rpc::Import>(store.import(&inputs))
        }
    }
}

fn input(draft: LoginDraft) -> CredentialInput {
    CredentialInput {
        origin: draft.origin,
        username: draft.username,
        password: Zeroizing::new(draft.password),
        username_element: draft.username_element,
        password_element: draft.password_element,
    }
}

fn encode<M: RpcMethod>(result: Result<M::Output, PasswordError>) -> Reply {
    match result {
        Ok(value) => M::reply(&value).unwrap_or_else(|_| {
            failure(
                RpcErrorCode::Internal,
                "saved password reply encoding failed",
            )
        }),
        Err(PasswordError::Invalid) => failure(RpcErrorCode::InvalidRequest, "invalid saved login"),
        Err(PasswordError::Capacity) => {
            failure(RpcErrorCode::ResourceExhausted, "too many saved logins")
        }
        Err(PasswordError::Storage(_)) => {
            failure(RpcErrorCode::Internal, "saved password storage failed")
        }
    }
}

fn failure(code: RpcErrorCode, message: &str) -> Reply {
    Reply::Error(RpcError {
        code,
        message: message.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_passwords::MemoryVault;
    use cate_protocol::browser_password_rpc::{FillRequest, SavedLogin};

    #[tokio::test]
    async fn a_password_reaches_only_a_page_of_its_origin_and_saving_needs_a_shown_page() {
        let store = PasswordStore::new(Box::new(MemoryVault::default()), "fixture").unwrap();
        let store = Arc::new(store);
        let service = |shows_pages| PasswordService {
            store: Some(store.clone()),
            admitted: true,
            drives_pages: false,
            shows_pages,
        };
        let request = |method, params| RpcRequest {
            id: 1,
            method,
            params,
        };
        let draft = serde_json::json!({
            "origin": "https://example.com", "username": "me", "password": "fixture secret",
        });
        let save = || request(<rpc::Save as RpcMethod>::SPEC.name, draft.clone());
        assert!(matches!(service(false).call(save()).await, Reply::Error(_)));
        assert!(matches!(service(true).call(save()).await, Reply::Ok(_)));
        let fill = |url: &str| {
            let wanted = FillRequest {
                login: SavedLogin {
                    origin: "https://example.com".into(),
                    username: "me".into(),
                },
                url: url.into(),
            };
            request(
                <rpc::Fill as RpcMethod>::SPEC.name,
                serde_json::to_value(wanted).unwrap(),
            )
        };
        let Reply::Ok(other) = service(true).call(fill("https://example.org")).await else {
            panic!("another origin was refused with an error");
        };
        assert!(other.is_null());
        let Reply::Ok(own) = service(true).call(fill("https://example.com/in")).await else {
            panic!("its own origin was refused");
        };
        assert_eq!(own["password"], "fixture secret");
    }
}
