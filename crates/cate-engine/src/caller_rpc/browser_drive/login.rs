//! `cate browser login` and `signup`: the runtime picks or makes up the
//! password and has the page's client fill it. The caller never sees it.

use crate::{
    browser_data_rpc::PageOperationRouter,
    browser_passwords::{CredentialInput, PasswordStore, generate_password},
};
use cate_model::PanelId;
use cate_protocol::{
    browser_data_rpc::{DrivenPage, PageAction, PageOperationResult, PageResult, PageTarget},
    browser_host::LoginReply,
    browser_password_rpc::{SavedLogin, Secret, secure_login_origin},
    external_api::BrowserDriveRefusal as Refusal,
};
use zeroize::Zeroizing;

type Outcome = Result<PageOperationResult, Refusal>;

/// Why a step ended the command.
enum Stop {
    Outcome(Outcome),
    Failed(String),
}

impl From<Stop> for Outcome {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Outcome(outcome) => outcome,
            Stop::Failed(message) => Ok(PageOperationResult::Failed { message }),
        }
    }
}

fn told(text: String) -> Outcome {
    Ok(PageOperationResult::Done {
        result: Some(PageResult::Text { text }),
    })
}

fn broken(what: &str) -> Stop {
    Stop::Failed(format!("browser-fill-postcondition-failed: {what}"))
}

/// One step on the page: what the client's page answered.
async fn step(
    pages: &PageOperationRouter,
    page: &DrivenPage,
    action: PageAction,
) -> Result<LoginReply, Stop> {
    match pages.dispatch(page.clone(), action).await {
        Ok(PageOperationResult::Done {
            result: Some(PageResult::Text { text }),
        }) => match serde_json::from_str(&text) {
            Ok(LoginReply::Refused { code }) => Err(Stop::Failed(code)),
            Ok(reply) => Ok(reply),
            Err(_) => Err(broken("the page sent an invalid answer")),
        },
        Ok(PageOperationResult::Failed { message }) => Err(Stop::Failed(message)),
        Ok(_) => Err(broken("the page sent no answer")),
        Err(refusal) => Err(Stop::Outcome(Err(refusal))),
    }
}

/// The login field of the page, the origin of its frame and the store.
async fn field(
    pages: &PageOperationRouter,
    page: &DrivenPage,
    target: Option<PageTarget>,
) -> Result<(u64, String, std::sync::Arc<PasswordStore>), Stop> {
    let store = pages.passwords().ok_or_else(|| {
        Stop::Failed("browser-login-unavailable: this runtime keeps no password store".into())
    })?;
    if !pages.driven_here(page) {
        return Err(Stop::Failed(
            "browser-login-unavailable: a password is filled only into a page shown on the \
             computer this workspace is on"
                .into(),
        ));
    }
    match step(pages, page, PageAction::FindLogin { target }).await? {
        LoginReply::Field { field, origin } => {
            let origin = secure_login_origin(&origin).ok_or_else(|| {
                Stop::Failed(
                    "browser-login-origin-mismatch: passwords go only to https pages and to \
                     this computer"
                        .into(),
                )
            })?;
            Ok((field, origin, store))
        }
        _ => Err(broken("the page sent an invalid answer")),
    }
}

fn host(origin: &str) -> &str {
    let authority = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host)
}

fn saved(store: &PasswordStore, origin: &str) -> Result<Vec<SavedLogin>, Stop> {
    store.suggestions(origin).map_err(|_| {
        Stop::Failed("browser-login-unavailable: the saved logins cannot be read".into())
    })
}

pub(super) async fn sign_in(
    pages: &PageOperationRouter,
    page: DrivenPage,
    target: Option<PageTarget>,
    username: Option<String>,
) -> Outcome {
    fill_saved(pages, page, target, username)
        .await
        .unwrap_or_else(Outcome::from)
}

async fn fill_saved(
    pages: &PageOperationRouter,
    page: DrivenPage,
    target: Option<PageTarget>,
    username: Option<String>,
) -> Result<Outcome, Stop> {
    let (field, origin, store) = field(pages, &page, target).await?;
    let logins = saved(&store, &origin)?;
    let host = host(&origin);
    let names = || {
        logins
            .iter()
            .map(|login| login.username.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let login = match (&username, logins.as_slice()) {
        (_, []) => {
            return Err(Stop::Failed(format!(
                "browser-login-no-saved-password: there is no saved password for {host}. Ask the \
                 person to sign in, or to save the login in the browser panel."
            )));
        }
        (Some(username), _) => logins
            .iter()
            .find(|login| &login.username == username)
            .ok_or_else(|| {
                Stop::Failed(format!(
                    "browser-login-no-such-user: the saved logins for {host} are {}",
                    names()
                ))
            })?,
        (None, [only]) => only,
        (None, _) => {
            return Err(Stop::Failed(format!(
                "browser-login-ambiguous: {host} has several saved logins ({}); pick one with \
                 --user <name>",
                names()
            )));
        }
    };
    let password = store
        .reveal(login)
        .ok()
        .flatten()
        .ok_or_else(|| broken("the saved login is gone"))?;
    // Remembered first: the page may show it even if the answer gets lost.
    pages.filled(&page.panel, &password);
    let fill = PageAction::FillLogin {
        field,
        origin: origin.clone(),
        username: login.username.clone(),
        password: Secret(password.to_string()),
    };
    let LoginReply::Filled { password, .. } = step(pages, &page, fill).await? else {
        return Err(broken("the page sent an invalid answer"));
    };
    let who = match login.username.as_str() {
        "" => "this site",
        username => username,
    };
    Ok(told(if password {
        format!(
            "Filled the saved login for {who}; the password is hidden. Submit the form to sign in."
        )
    } else {
        format!(
            "Filled the username {who}; this step asks for no password. Continue, then run login \
             again on the password step."
        )
    }))
}

pub(super) async fn sign_up(
    pages: &PageOperationRouter,
    page: DrivenPage,
    target: Option<PageTarget>,
    username: String,
    password: Option<Secret>,
) -> Outcome {
    fill_new(pages, page, target, username, password)
        .await
        .unwrap_or_else(Outcome::from)
}

async fn fill_new(
    pages: &PageOperationRouter,
    page: DrivenPage,
    target: Option<PageTarget>,
    username: String,
    password: Option<Secret>,
) -> Result<Outcome, Stop> {
    let (_, origin, store) =
        field(pages, &page, target.clone())
            .await
            .map_err(|stop| match stop {
                Stop::Failed(code) if code == "browser-login-field-not-found" => {
                    Stop::Failed("browser-signup-field-not-found".into())
                }
                stop => stop,
            })?;
    if saved(&store, &origin)?
        .iter()
        .any(|login| login.username == username)
    {
        return Err(Stop::Failed(format!(
            "browser-signup-exists: there is already a saved login for {} as {username}; sign in \
             with cate browser login",
            host(&origin)
        )));
    }
    let password = match password {
        Some(password) => Zeroizing::new(password.0.clone()),
        None => generate_password().map_err(|_| broken("no password could be generated"))?,
    };
    pages.filled(&page.panel, &password);
    let fill = PageAction::FillSignup {
        target,
        origin: origin.clone(),
        password: Secret(password.to_string()),
    };
    let LoginReply::Filled { fields, .. } = step(pages, &page, fill).await? else {
        return Err(broken("the page sent an invalid answer"));
    };
    store
        .save(&CredentialInput {
            origin,
            username,
            password,
            username_element: String::new(),
            password_element: String::new(),
        })
        .map_err(|_| broken("the password was filled but could not be saved"))?;
    let filled = match fields {
        1 => "the password field".to_owned(),
        more => format!("{more} password fields"),
    };
    Ok(told(format!(
        "Filled a password into {filled}; the password is hidden and is saved as this site's \
         login. Fill in the rest of the form, then submit it."
    )))
}

/// A result without the passwords that went into the panel's pages.
pub(super) fn redacted(
    pages: &PageOperationRouter,
    panel: &PanelId,
    result: PageOperationResult,
) -> PageOperationResult {
    match result {
        PageOperationResult::Done {
            result: Some(PageResult::Text { text }),
        } => PageOperationResult::Done {
            result: Some(PageResult::Text {
                text: pages.without_passwords(panel, text),
            }),
        },
        PageOperationResult::Failed { message } => PageOperationResult::Failed {
            message: pages.without_passwords(panel, message),
        },
        other => other,
    }
}
