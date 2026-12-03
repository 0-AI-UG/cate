use super::{
    BundledSkills,
    http::{self, DownloadError},
};
use cate_protocol::{RpcError, RpcErrorCode, skill_rpc as rpc};
use reqwest::{StatusCode, Url};
use std::{future::Future, sync::Mutex};
use tokio::{sync::Semaphore, time::Instant};

const MAX_IN_FLIGHT: usize = 4;
const RAW_CONTENT: &str = "application/vnd.github.raw+json";

pub(super) struct PreviewReads {
    permits: Semaphore,
    retry_until: Mutex<Option<Instant>>,
}

impl PreviewReads {
    pub(super) fn new() -> Self {
        Self {
            permits: Semaphore::new(MAX_IN_FLIGHT),
            retry_until: Mutex::new(None),
        }
    }

    pub(super) async fn download<F: Future<Output = Result<Vec<u8>, DownloadError>>>(
        &self,
        url: Url,
        fetch: impl FnOnce(Url) -> F,
    ) -> Result<Vec<u8>, RpcError> {
        let _permit = self.permits.try_acquire().map_err(|_| {
            err(
                RpcErrorCode::ResourceExhausted,
                "too many remote skill requests in progress",
            )
        })?;
        if self
            .retry_until
            .lock()
            .map_err(|_| unavailable())?
            .is_some_and(|until| Instant::now() < until)
        {
            return Err(rate_limited());
        }
        let result = fetch(url).await;
        if let Err(DownloadError::RateLimited(delay)) = &result {
            let mut retry_until = self.retry_until.lock().map_err(|_| unavailable())?;
            let next = Instant::now() + *delay;
            *retry_until = Some(retry_until.map_or(next, |until| until.max(next)));
        }
        result.map_err(download_error)
    }
}

impl BundledSkills {
    pub(super) async fn preview(
        &self,
        request: rpc::SkillPreviewRequest,
    ) -> Result<rpc::SkillPreview, RpcError> {
        self.preview_with(request, fetch).await
    }

    pub(super) async fn preview_with<F: Future<Output = Result<Vec<u8>, DownloadError>>>(
        &self,
        request: rpc::SkillPreviewRequest,
        fetch: impl FnOnce(Url) -> F,
    ) -> Result<rpc::SkillPreview, RpcError> {
        let id = request.id;
        let (origin, markdown) = if let Some(bundle) = self.skills.get(&id) {
            let bytes = bundle.get("SKILL.md").ok_or_else(missing)?;
            (rpc::SkillCatalogOrigin::Bundled, markdown(bytes)?)
        } else {
            let (origin, source) = self.remote_source(&id).await.ok_or_else(missing)?;
            let url = preview_url(source.clone()).ok_or_else(unavailable)?;
            let download = self.previews.download(url, fetch).await;
            let current = self.remote_source(&id).await.ok_or_else(missing)?;
            if current != (origin, source) {
                return Err(err(
                    RpcErrorCode::Conflict,
                    "skill catalog source changed during preview",
                ));
            }
            (origin, markdown(&download?)?)
        };
        Ok(rpc::SkillPreview {
            id,
            origin,
            markdown,
        })
    }
}

fn preview_url(source: rpc::SkillSourceSpec) -> Option<Url> {
    let source = source.normalized()?;
    let mut url = http::github_repo_url(&source.repo)?;
    {
        let mut segments = url.path_segments_mut().ok()?;
        segments.push("contents");
        if let Some(path) = &source.path {
            segments.extend(path.split('/'));
        }
        segments.push("SKILL.md");
    }
    if let Some(reference) = source.reference {
        url.query_pairs_mut().append_pair("ref", &reference);
    }
    Some(url)
}

async fn fetch(url: Url) -> Result<Vec<u8>, DownloadError> {
    let response = http::github_get(url, RAW_CONTENT).await?;
    if response.status() == StatusCode::OK
        && response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|media| {
                matches!(media, "application/json" | "application/vnd.github+json")
            })
    {
        return Err(DownloadError::Unavailable);
    }
    http::read_body(response, rpc::MAX_SKILL_PREVIEW_BYTES).await
}

fn markdown(bytes: &[u8]) -> Result<String, RpcError> {
    if bytes.len() > rpc::MAX_SKILL_PREVIEW_BYTES {
        return Err(too_large());
    }
    std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| {
        err(
            RpcErrorCode::Internal,
            "skill preview is not UTF-8 Markdown",
        )
    })
}

fn download_error(cause: DownloadError) -> RpcError {
    match cause {
        DownloadError::TooLarge => err(
            RpcErrorCode::ResourceExhausted,
            "remote skill response exceeds its size limit",
        ),
        DownloadError::RateLimited(_) => rate_limited(),
        DownloadError::Status(StatusCode::NOT_FOUND | StatusCode::FORBIDDEN) => {
            err(RpcErrorCode::Gone, "remote skill resource is unavailable")
        }
        _ => err(
            RpcErrorCode::Internal,
            "could not retrieve remote skill resource",
        ),
    }
}

fn rate_limited() -> RpcError {
    err(
        RpcErrorCode::ResourceExhausted,
        "GitHub skill requests are rate limited",
    )
}

fn missing() -> RpcError {
    err(RpcErrorCode::Gone, "skill preview is unavailable")
}

fn unavailable() -> RpcError {
    err(
        RpcErrorCode::Internal,
        "could not retrieve remote skill preview",
    )
}

fn too_large() -> RpcError {
    err(
        RpcErrorCode::ResourceExhausted,
        "skill preview exceeds its size limit",
    )
}

fn err(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "b0c971d3-566d-4fa0-8f32-f7053de9a7ec";
    const ORIGINAL: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const REPLACEMENT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn registered_entry(id: &str, reference: &str) -> rpc::SkillCatalogEntry {
        rpc::SkillCatalogEntry {
            id: id.into(),
            name: "Example".into(),
            origin: rpc::SkillCatalogOrigin::Registered,
            source: Some(rpc::SkillSourceSpec {
                repo: "example/fixture".into(),
                reference: Some(reference.into()),
                path: Some("skills/example".into()),
            }),
            stars: None,
            updated_at: None,
        }
    }

    #[test]
    fn preview_url_keeps_repository_path_and_ref_in_separate_components() {
        let source = rpc::SkillSourceSpec {
            repo: "Owner/Repo".into(),
            path: Some("skills/a b#c%2F".into()),
            reference: Some("release/多言語".into()),
        };
        let url = preview_url(source.clone()).unwrap();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("api.github.com"));
        assert_eq!(
            url.path(),
            "/repos/owner/repo/contents/skills/a%20b%23c%252F/SKILL.md"
        );
        assert_eq!(
            url.query_pairs().next().unwrap(),
            ("ref".into(), "release/多言語".into())
        );
        assert!(
            preview_url(rpc::SkillSourceSpec {
                path: Some("skills/../outside".into()),
                ..source
            })
            .is_none()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn remote_preview_resolves_known_catalog_entries_and_bounds_results() {
        let catalog = BundledSkills::open(None).await.unwrap();
        let request = rpc::SkillPreviewRequest {
            id: "cate/cate-cli".into(),
        };
        let result = catalog.preview_with(request.clone(), |url| async move {
            assert_eq!(url.as_str(), "https://api.github.com/repos/0-ai-ug/cate/contents/skills/cate-cli/SKILL.md?ref=main");
            Ok(b"# Remote fixture\n".to_vec())
        }).await.unwrap();
        assert_eq!(result.id, request.id);
        assert_eq!(result.origin, rpc::SkillCatalogOrigin::Curated);
        assert_eq!(result.markdown, "# Remote fixture\n");

        let unavailable = catalog
            .preview_with(
                rpc::SkillPreviewRequest {
                    id: "unknown/skill".into(),
                },
                |_| async { panic!("unknown IDs must never fetch") },
            )
            .await
            .unwrap_err();
        assert_eq!(unavailable.code, RpcErrorCode::Gone);
        let binary = catalog
            .preview_with(request.clone(), |_| async { Ok(vec![0xff]) })
            .await
            .unwrap_err();
        assert_eq!(binary.code, RpcErrorCode::Internal);
        let large = catalog
            .preview_with(request.clone(), |_| async {
                Ok(vec![b'x'; rpc::MAX_SKILL_PREVIEW_BYTES + 1])
            })
            .await
            .unwrap_err();
        assert_eq!(large.code, RpcErrorCode::ResourceExhausted);
        let busy_permits = catalog
            .previews
            .permits
            .acquire_many(MAX_IN_FLIGHT as u32)
            .await
            .unwrap();
        let busy = catalog
            .preview_with(request.clone(), |_| async {
                panic!("a busy preview worker must never fetch")
            })
            .await
            .unwrap_err();
        assert_eq!(busy.code, RpcErrorCode::ResourceExhausted);
        drop(busy_permits);

        let delay = std::time::Duration::from_secs(19);
        let limited = catalog
            .preview_with(request.clone(), |_| async {
                Err(DownloadError::RateLimited(delay))
            })
            .await
            .unwrap_err();
        assert_eq!(limited.code, RpcErrorCode::ResourceExhausted);
        let retry = catalog
            .preview_with(request.clone(), |_| async {
                panic!("rate-limited preview must wait for the retry interval")
            })
            .await
            .unwrap_err();
        assert_eq!(retry, limited);
        tokio::time::advance(delay).await;
        assert!(
            catalog
                .preview_with(request, |_| async { Ok(b"# retry".to_vec()) })
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn registered_preview_rejects_a_removed_or_replaced_source_during_fetch() {
        let catalog = BundledSkills::open(None).await.unwrap();
        let id = format!("registered-{SOURCE}/{}", "1".repeat(64));
        let request = rpc::SkillPreviewRequest { id: id.clone() };

        for (replace, expected) in [(false, RpcErrorCode::Gone), (true, RpcErrorCode::Conflict)] {
            catalog
                .registered
                .snapshots
                .lock()
                .await
                .insert(SOURCE.into(), vec![registered_entry(&id, ORIGINAL)]);
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, resume) = tokio::sync::oneshot::channel();
            let preview = catalog.preview_with(request.clone(), |url| async move {
                assert_eq!(
                    url.query_pairs().next(),
                    Some(("ref".into(), ORIGINAL.into()))
                );
                started.send(()).unwrap();
                resume.await.unwrap();
                Ok(b"# Retired Markdown\n".to_vec())
            });
            let change_source = async {
                ready.await.unwrap();
                let mut snapshots = catalog.registered.snapshots.lock().await;
                if replace {
                    snapshots.insert(SOURCE.into(), vec![registered_entry(&id, REPLACEMENT)]);
                } else {
                    snapshots.remove(SOURCE);
                }
                release.send(()).unwrap();
            };
            let (result, ()) = tokio::join!(preview, change_source);
            assert_eq!(result.unwrap_err().code, expected);
        }

        let current = catalog
            .preview_with(request, |url| async move {
                assert_eq!(
                    url.query_pairs().next(),
                    Some(("ref".into(), REPLACEMENT.into()))
                );
                Ok(b"# Current Markdown\n".to_vec())
            })
            .await
            .unwrap();
        assert_eq!(current.id, id);
        assert_eq!(current.origin, rpc::SkillCatalogOrigin::Registered);
        assert_eq!(current.markdown, "# Current Markdown\n");
    }

    #[tokio::test]
    async fn registered_preview_revalidates_selection_after_a_failed_fetch() {
        let id = format!("registered-{SOURCE}/{}", "1".repeat(64));
        for (reference, code) in [
            (None, RpcErrorCode::Gone),
            (Some(REPLACEMENT), RpcErrorCode::Conflict),
            (Some(ORIGINAL), RpcErrorCode::ResourceExhausted),
        ] {
            let catalog = BundledSkills::open(None).await.unwrap();
            catalog
                .registered
                .snapshots
                .lock()
                .await
                .insert(SOURCE.into(), vec![registered_entry(&id, ORIGINAL)]);
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, resume) = tokio::sync::oneshot::channel();
            let preview = catalog.preview_with(
                rpc::SkillPreviewRequest { id: id.clone() },
                |_| async move {
                    started.send(()).unwrap();
                    resume.await.unwrap();
                    Err(DownloadError::RateLimited(std::time::Duration::from_secs(
                        30,
                    )))
                },
            );
            let change_source = async {
                ready.await.unwrap();
                let mut snapshots = catalog.registered.snapshots.lock().await;
                if let Some(reference) = reference {
                    snapshots.insert(SOURCE.into(), vec![registered_entry(&id, reference)]);
                } else {
                    snapshots.remove(SOURCE);
                }
                release.send(()).unwrap();
            };
            let (result, ()) = tokio::join!(preview, change_source);
            let failure = result.unwrap_err();
            assert_eq!(failure.code, code);
            if reference == Some(ORIGINAL) {
                assert_eq!(failure, rate_limited());
            }
            assert!(catalog.previews.retry_until.lock().unwrap().is_some());
        }
    }
}
