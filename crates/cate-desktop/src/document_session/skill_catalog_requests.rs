use cate_protocol::{Message, Reply, RpcError, RpcErrorCode, RpcMethod, skill_rpc as rpc};
use std::collections::BTreeSet;

#[derive(Clone)]
pub enum SkillCatalogCommand {
    Page(rpc::SkillCatalogRequest),
    Refresh,
    Preview(rpc::SkillPreviewRequest),
    Installations(rpc::CatalogInstallationsRequest),
}

#[derive(Debug, PartialEq, Eq)]
pub enum SkillCatalogResponse {
    Page(rpc::SkillCatalogPage),
    Refresh(rpc::CatalogRefreshStatus),
    Preview(rpc::SkillPreview),
    Installations(rpc::CatalogInstallationsSnapshot),
}

enum ReplyKind {
    Page(Option<rpc::SkillCatalogCursor>),
    Refresh,
    Preview(String),
    Installations(String),
}

#[derive(Default)]
pub(super) struct SkillCatalogRequests {
    next: u64,
    queued: Option<(Message, ReplyKind)>,
    pending: Option<(u64, ReplyKind)>,
    cancel: Option<u64>,
    result: Option<Result<SkillCatalogResponse, RpcError>>,
}

impl SkillCatalogRequests {
    pub(super) fn queue(&mut self, command: SkillCatalogCommand) -> bool {
        if self.queued.is_some() || self.pending.is_some() || self.result.is_some() {
            return false;
        }
        let Some(id) = self.next.checked_add(1) else {
            return false;
        };
        let (message, kind) = match command {
            SkillCatalogCommand::Page(request) if request.valid() => (
                rpc::Catalog::request(id, &request),
                ReplyKind::Page(request.after),
            ),
            SkillCatalogCommand::Refresh => {
                (rpc::RefreshCatalog::request(id, &()), ReplyKind::Refresh)
            }
            SkillCatalogCommand::Preview(request) if request.valid() => (
                rpc::Preview::request(id, &request),
                ReplyKind::Preview(request.id),
            ),
            SkillCatalogCommand::Installations(request) if request.valid() => (
                rpc::CatalogInstallations::request(id, &request),
                ReplyKind::Installations(request.id),
            ),
            _ => return false,
        };
        let Ok(message) = message else {
            return false;
        };
        self.next = id;
        self.queued = Some((message, kind));
        true
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let (message, kind) = self.queued.take()?;
        let Message::Request { id, .. } = &message else {
            unreachable!("skill catalog queue holds a request")
        };
        self.pending = Some((*id, kind));
        Some(message)
    }

    pub(super) fn take_result(&mut self) -> Option<Result<SkillCatalogResponse, RpcError>> {
        self.result.take()
    }

    pub(super) fn cancel(&mut self) {
        self.queued = None;
        self.result = None;
        if let Some((id, _)) = self.pending.take() {
            self.cancel = Some(id);
        }
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        if !matches!(self.pending, Some((pending, _)) if pending == id) {
            return;
        }
        let (_, kind) = self.pending.take().expect("matched skill catalog request");
        self.result = Some(match reply {
            Reply::Ok(value) => kind.decode(value).ok_or_else(|| RpcError {
                code: RpcErrorCode::Internal,
                message: "invalid skill catalog response".into(),
            }),
            Reply::Error(error) => Err(error),
        });
    }

    pub(super) fn expire(&mut self, id: u64) {
        if matches!(self.pending, Some((pending, _)) if pending == id) {
            self.cancel();
            self.result = Some(Err(RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                message: "skill catalog request expired".into(),
            }));
        }
    }
}

impl ReplyKind {
    fn decode(self, value: serde_json::Value) -> Option<SkillCatalogResponse> {
        match self {
            Self::Page(previous) => {
                let page = rpc::Catalog::decode_output(value).ok()?;
                if page.skills.len() > rpc::MAX_SKILL_CATALOG_PAGE {
                    return None;
                }
                let mut ids = BTreeSet::new();
                if page.skills.iter().any(|entry| {
                    !rpc::valid_catalog_id(&entry.id)
                        || previous.as_ref().is_some_and(|after| entry.id == after.id)
                        || !ids.insert(entry.id.as_str())
                }) {
                    return None;
                }
                if let Some(next) = &page.next
                    && (page.skills.last().is_none_or(|last| last.id != next.id)
                        || previous.is_some_and(|after| after.revision != next.revision)
                        || !rpc::SkillCatalogRequest {
                            query: None,
                            after: Some(next.clone()),
                        }
                        .valid())
                {
                    return None;
                }
                Some(SkillCatalogResponse::Page(page))
            }
            Self::Refresh => {
                let refresh = rpc::RefreshCatalog::decode_output(value).ok()?;
                Some(SkillCatalogResponse::Refresh(refresh.status))
            }
            Self::Preview(id) => {
                let preview = rpc::Preview::decode_output(value).ok()?;
                (preview.id == id && preview.markdown.len() <= rpc::MAX_SKILL_PREVIEW_BYTES)
                    .then_some(SkillCatalogResponse::Preview(preview))
            }
            Self::Installations(id) => {
                let snapshot = rpc::CatalogInstallations::decode_output(value).ok()?;
                (snapshot.id == id && snapshot.valid())
                    .then_some(SkillCatalogResponse::Installations(snapshot))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview() -> rpc::SkillPreviewRequest {
        rpc::SkillPreviewRequest {
            id: "cate/review".into(),
        }
    }

    fn page() -> rpc::SkillCatalogPage {
        rpc::SkillCatalogPage {
            curated_at: "2026-11-23".into(),
            skills: Vec::new(),
            next: None,
        }
    }

    #[test]
    fn skill_catalog_refresh_sends_the_explicit_rpc_and_reports_its_status() {
        let mut requests = SkillCatalogRequests::default();
        assert!(requests.queue(SkillCatalogCommand::Refresh));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 1, method, .. }) if method == rpc::REFRESH_CATALOG
        ));
        let status = rpc::CatalogRefreshStatus::Unavailable;
        requests.receive(
            1,
            rpc::RefreshCatalog::reply(&rpc::CatalogRefresh {
                status,
                curated_at: "2026-11-23".into(),
            })
            .unwrap(),
        );
        assert_eq!(
            requests.take_result(),
            Some(Ok(SkillCatalogResponse::Refresh(status)))
        );
    }

    #[test]
    fn skill_catalog_replacement_cancels_and_rejects_late_replies() {
        let mut requests = SkillCatalogRequests::default();
        assert!(requests.queue(SkillCatalogCommand::Preview(preview())));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 1, method, .. }) if method == rpc::PREVIEW
        ));
        requests.cancel();
        assert!(
            requests.queue(SkillCatalogCommand::Page(rpc::SkillCatalogRequest {
                query: Some("review".into()),
                after: None,
            }))
        );
        assert_eq!(requests.take_request(), Some(Message::Cancel { id: 1 }));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 2, method, .. }) if method == rpc::CATALOG
        ));
        let stale = rpc::SkillPreview {
            id: preview().id,
            origin: rpc::SkillCatalogOrigin::Bundled,
            markdown: "# Stale preview".into(),
        };
        requests.receive(1, rpc::Preview::reply(&stale).unwrap());
        assert!(requests.take_result().is_none());
        requests.receive(2, rpc::Catalog::reply(&page()).unwrap());
        assert_eq!(
            requests.take_result(),
            Some(Ok(SkillCatalogResponse::Page(page())))
        );
    }

    #[test]
    fn skill_catalog_preview_checks_identity_and_retires_on_deadline() {
        let mut requests = SkillCatalogRequests::default();
        assert!(requests.queue(SkillCatalogCommand::Preview(preview())));
        assert!(requests.take_request().is_some());
        requests.receive(
            1,
            rpc::Preview::reply(&rpc::SkillPreview {
                id: "cate/other".into(),
                origin: rpc::SkillCatalogOrigin::Bundled,
                markdown: "# Wrong skill".into(),
            })
            .unwrap(),
        );
        assert!(matches!(
            requests.take_result(),
            Some(Err(RpcError {
                code: RpcErrorCode::Internal,
                ..
            }))
        ));
        assert!(requests.queue(SkillCatalogCommand::Preview(preview())));
        assert!(requests.take_request().is_some());
        requests.expire(2);
        assert!(matches!(
            requests.take_result(),
            Some(Err(RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                ..
            }))
        ));
        assert_eq!(requests.take_request(), Some(Message::Cancel { id: 2 }));
    }

    #[test]
    fn skill_catalog_installations_rejects_unrelated_or_invalid_replies() {
        let request = rpc::CatalogInstallationsRequest {
            id: "cate/current".into(),
        };
        let bundled = rpc::CatalogInstallationTarget::Bundled(rpc::BundledSkillTarget {
            id: request.id.clone(),
            provider: cate_model::AgentProvider::Codex,
        });
        let mut requests = SkillCatalogRequests::default();
        let foreign = rpc::CatalogInstallationsSnapshot {
            id: "cate/foreign".into(),
            targets: Vec::new(),
        };
        let repeated = rpc::CatalogInstallationsSnapshot {
            id: request.id.clone(),
            targets: vec![bundled.clone(), bundled.clone()],
        };
        for (index, invalid) in [foreign, repeated].into_iter().enumerate() {
            let id = index as u64 + 1;
            assert!(requests.queue(SkillCatalogCommand::Installations(request.clone())));
            assert!(matches!(
                requests.take_request(),
                Some(Message::Request { id: actual, method, .. })
                    if actual == id && method == rpc::CATALOG_INSTALLATIONS
            ));
            requests.receive(id, rpc::CatalogInstallations::reply(&invalid).unwrap());
            assert!(matches!(
                requests.take_result(),
                Some(Err(RpcError {
                    code: RpcErrorCode::Internal,
                    ..
                }))
            ));
        }
        let valid = rpc::CatalogInstallationsSnapshot {
            id: request.id.clone(),
            targets: vec![bundled],
        };
        assert!(requests.queue(SkillCatalogCommand::Installations(request)));
        assert!(requests.take_request().is_some());
        requests.receive(3, rpc::CatalogInstallations::reply(&valid).unwrap());
        assert_eq!(
            requests.take_result(),
            Some(Ok(SkillCatalogResponse::Installations(valid)))
        );
    }
}
