//! Workspace RPC over the injected saved password store. Transport admission
//! already limits `reveal` and `save` to clients on this host; `save` also
//! needs a client that drives pages. A runtime composed without a vault
//! answers every call with `MethodNotFound`.
use super::{CredentialInput, PasswordError, PasswordStore};
use cate_protocol::{
    ClientFeature, Reply, RpcError, RpcErrorCode, RpcMethod,
    browser_password_rpc::{
        self as rpc, LoginDraft, MAX_IMPORT_LOGINS, RevealedPassword, SavedLoginChange,
    },
};
use cate_transport::RpcRequest;
use std::sync::Arc;
use zeroize::Zeroizing;

pub(crate) struct PasswordService {
    store: Option<Arc<PasswordStore>>,
    admitted: bool,
    drives_pages: bool,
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
        if matches!(call, rpc::Call::Save(_) | rpc::Call::Import(_)) && !self.drives_pages {
            return failure(RpcErrorCode::Unauthorized, "saving needs a page driver");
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
