//! What the Repository dialog calls its checkouts.

use cate_client::name_at;
use cate_model::Document;
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{Checkouts, LinkedCheckout, LinkedWorktree},
};
use std::sync::Arc;

/// What the Repository dialog names its checkouts by.
#[derive(Clone, Default)]
pub(super) struct CheckoutNames {
    pub document: Option<Arc<Document>>,
    pub git: Arc<Checkouts>,
}

impl PartialEq for CheckoutNames {
    fn eq(&self, other: &Self) -> bool {
        self.document.as_ref().map(Arc::as_ptr) == other.document.as_ref().map(Arc::as_ptr)
            && Arc::ptr_eq(&self.git, &other.git)
    }
}

impl CheckoutNames {
    fn at(&self, path: &str) -> String {
        self.document.as_ref().map_or_else(
            || name_at(&Document::default(), path, &self.git),
            |document| name_at(document, path, &self.git),
        )
    }

    /// `folder` is what to call it until the runtime told where it is.
    pub fn primary(&self, folder: &str) -> String {
        self.git
            .primary
            .as_ref()
            .map_or_else(|| folder.to_owned(), |primary| self.at(&primary.path))
    }

    pub fn linked(&self, checkout: &LinkedWorktree) -> String {
        match &checkout.checkout {
            LinkedCheckout::Ready {
                path: FilePath::Utf8(path),
            }
            | LinkedCheckout::Missing {
                path: FilePath::Utf8(path),
            } => self.at(path),
            _ => super::repository::file_path_label(&checkout.registration),
        }
    }
}
