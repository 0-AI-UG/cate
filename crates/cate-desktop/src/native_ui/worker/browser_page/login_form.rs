//! The saved logins of a login field a page put the keyboard in. The host
//! watches the field; here only the choice the person can make is built.
use cate_protocol::{
    browser_host::PageLogin,
    browser_password_rpc::{SavedLogin, secure_login_origin},
};

/// As many as the offer lists.
const MAX_OFFERED: usize = 12;

#[derive(Clone)]
pub(in crate::native_ui) struct AutofillOffer {
    pub page: PageLogin,
    pub logins: Vec<SavedLogin>,
}

impl AutofillOffer {
    /// Only the logins of the field's own origin, on a connection that may
    /// carry a password.
    pub(super) fn admitted(page: PageLogin, mut logins: Vec<SavedLogin>) -> Option<Self> {
        if secure_login_origin(&page.origin).as_deref() != Some(&page.origin) {
            return None;
        }
        logins.retain(|login| login.origin == page.origin && login.valid());
        logins.truncate(MAX_OFFERED);
        (!logins.is_empty()).then_some(Self { page, logins })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(origin: &str) -> PageLogin {
        PageLogin {
            field: 2,
            asked: 1,
            origin: origin.into(),
            left: 12,
            bottom: 34,
            viewport_width: 800,
            viewport_height: 600,
        }
    }

    fn login(origin: &str, username: &str) -> SavedLogin {
        SavedLogin {
            origin: origin.into(),
            username: username.into(),
        }
    }

    #[test]
    fn a_field_is_offered_only_logins_of_its_exact_origin() {
        let own = login("https://site.test", "me");
        let others = [
            login("https://other.site.test", "you"),
            login("http://site.test", "them"),
            login("https://site.test:8443", "they"),
        ];
        let field = page("https://site.test");
        assert!(AutofillOffer::admitted(field.clone(), others.to_vec()).is_none());
        let mut logins = others.to_vec();
        logins.push(own.clone());
        assert_eq!(
            AutofillOffer::admitted(field, logins).unwrap().logins,
            [own]
        );
    }

    #[test]
    fn a_field_on_a_plain_connection_to_elsewhere_is_offered_nothing() {
        let origin = "http://site.test";
        assert!(AutofillOffer::admitted(page(origin), vec![login(origin, "me")]).is_none());
    }
}
