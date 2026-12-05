use super::{CuratedIndex, MAX_CURATED_SEED_BYTES};
use crate::skill_catalog::http;
use cate_protocol::skill_rpc::{CatalogRefresh, CatalogRefreshStatus as Status};
use reqwest::Client;
use std::{future::Future, io, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, OwnedRwLockReadGuard, RwLock},
    time::Instant,
};

const CURATED_URL: &str =
    "https://raw.githubusercontent.com/0-AI-UG/cate/main/registry/skills-index.json";
const REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);
const FAILURE_RETRY: Duration = Duration::from_secs(30);

pub(in crate::skill_catalog) struct CuratedCatalog {
    current: Arc<RwLock<Arc<CuratedIndex>>>,
    next_attempt: Mutex<Option<(Instant, Status)>>,
}

impl CuratedCatalog {
    pub(in crate::skill_catalog) fn load() -> io::Result<Self> {
        Ok(Self {
            current: Arc::new(RwLock::new(Arc::new(CuratedIndex::load()?))),
            next_attempt: Mutex::new(None),
        })
    }

    pub(super) async fn snapshot(&self) -> Arc<CuratedIndex> {
        Arc::clone(&*self.current.read().await)
    }

    pub(super) async fn read_current(&self) -> OwnedRwLockReadGuard<Arc<CuratedIndex>> {
        self.current.clone().read_owned().await
    }

    #[cfg(test)]
    pub(in crate::skill_catalog) async fn refresh_bytes(&self, bytes: &[u8]) -> CatalogRefresh {
        self.refresh_with(async { CuratedIndex::parse(bytes) })
            .await
    }

    pub(in crate::skill_catalog) async fn refresh(&self) -> CatalogRefresh {
        self.refresh_with(fetch_curated()).await
    }

    async fn refresh_with(
        &self,
        fetch: impl Future<Output = io::Result<CuratedIndex>>,
    ) -> CatalogRefresh {
        let Ok(mut next) = self.next_attempt.try_lock() else {
            return self.report(Status::Busy).await;
        };
        if let Some((deadline, status)) = *next
            && Instant::now() < deadline
        {
            return self.report(status).await;
        }
        let status = if let Ok(index) = fetch.await {
            let mut current = self.current.write().await;
            if index.generated_at > current.generated_at {
                *current = Arc::new(index);
                Status::Refreshed
            } else {
                Status::Unchanged
            }
        } else {
            Status::Unavailable
        };
        *next = Some(match status {
            Status::Unavailable => (Instant::now() + FAILURE_RETRY, Status::Unavailable),
            _ => (Instant::now() + REFRESH_INTERVAL, Status::Unchanged),
        });
        self.report(status).await
    }

    async fn report(&self, status: Status) -> CatalogRefresh {
        CatalogRefresh {
            status,
            curated_at: self.snapshot().await.generated_at.clone(),
        }
    }
}

async fn fetch_curated() -> io::Result<CuratedIndex> {
    let client =
        http::client().map_err(|_| io::Error::other("curated catalog client unavailable"))?;
    download(&client, CURATED_URL).await
}

async fn download(client: &Client, url: &str) -> io::Result<CuratedIndex> {
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(io::Error::other)?;
    let bytes = http::read_body(response, MAX_CURATED_SEED_BYTES)
        .await
        .map_err(|_| io::Error::other("curated skill index response failed validation"))?;
    CuratedIndex::parse(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skill_catalog::BundledSkills;
    use cate_protocol::{
        RpcErrorCode,
        skill_rpc::{
            SkillCatalogEntry, SkillCatalogOrigin, SkillCatalogRequest, SkillPreviewRequest,
            SkillSourceSpec,
        },
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const NEW_INDEX: &[u8] = br#"{
        "generatedAt":"2099-10-01T00:00:00.000Z",
        "skills":[{
            "id":"test/fresh-skill",
            "name":"Fresh Skill",
            "description":"Upstream description retained by the original index",
            "provenance":"curated",
            "source":{"repo":"Example/Skills","ref":"main","path":"skills/fresh"}
        }]
    }"#;

    #[tokio::test(start_paused = true)]
    async fn refresh_preserves_the_good_snapshot_and_invalidates_stale_catalog_cursors() {
        let skills = BundledSkills {
            curated: CuratedCatalog::load().unwrap(),
            skills: Default::default(),
            previews: crate::skill_catalog::preview::PreviewReads::new(),
            registered: Default::default(),
            external_install: tokio::sync::Mutex::new(()),
            catalog_mirrors_changed: Default::default(),
        };
        let request = SkillCatalogRequest {
            query: None,
            after: None,
        };
        let pinned = skills.catalog_page(request.clone()).await.unwrap();
        let offline = skills
            .curated
            .refresh_with(async { Err(io::Error::other("offline")) })
            .await;
        assert_eq!(offline.status, Status::Unavailable);
        assert_eq!(skills.catalog_page(request.clone()).await.unwrap(), pinned);
        let backoff = skills
            .curated
            .refresh_with(async { panic!("backoff must avoid fetching") })
            .await;
        assert_eq!(backoff.status, Status::Unavailable);

        tokio::time::advance(FAILURE_RETRY).await;
        let refreshed = skills
            .curated
            .refresh_with(async { CuratedIndex::parse(NEW_INDEX) })
            .await;
        assert_eq!(refreshed.status, Status::Refreshed);
        let page = skills.catalog_page(request.clone()).await.unwrap();
        assert_eq!(page.curated_at, refreshed.curated_at);
        assert_eq!(page.skills[0].id, "test/fresh-skill");
        assert_eq!(
            page.skills[0].source.as_ref().unwrap().repo,
            "example/skills"
        );
        let stale = skills
            .catalog_page(SkillCatalogRequest {
                after: pinned.next,
                ..request.clone()
            })
            .await
            .unwrap_err();
        assert_eq!(stale.code, RpcErrorCode::Conflict);
        assert_eq!(
            skills
                .curated
                .refresh_with(async { panic!("validity window must avoid fetching") })
                .await
                .status,
            Status::Unchanged
        );

        tokio::time::advance(REFRESH_INTERVAL).await;
        let older = skills
            .curated
            .refresh_with(async { CuratedIndex::load() })
            .await;
        assert_eq!(older.status, Status::Unchanged);
        tokio::time::advance(REFRESH_INTERVAL).await;
        let invalid_date = std::str::from_utf8(NEW_INDEX)
            .unwrap()
            .replace("2099-10-01", "2099-02-29");
        assert!(CuratedIndex::parse(invalid_date.as_bytes()).is_err());
        let malformed = skills
            .curated
            .refresh_with(async { CuratedIndex::parse(b"invalid JSON") })
            .await;
        assert_eq!(malformed.status, Status::Unavailable);
        assert_eq!(skills.catalog_page(request).await.unwrap(), page);
    }

    #[tokio::test]
    async fn catalog_search_matches_all_terms_across_skill_name_and_description() {
        let mut catalog = BundledSkills::open(None).await.unwrap();
        for id in ["cate/pdf-merge", "cate/pdf-read"] {
            catalog.skills.insert(
                id.into(),
                [("SKILL.md".into(), b"local bundled fixture".to_vec())].into(),
            );
        }
        const SOURCE: &str = "b0c971d3-566d-4fa0-8f32-f7053de9a7ec";
        let mut registered: Vec<_> = [
            ("pdf-import", "skills/merge/pdf-import"),
            ("pdf-view", "skills/view/pdf-view"),
        ]
        .into_iter()
        .map(|(name, path)| SkillCatalogEntry {
            id: format!(
                "registered-{SOURCE}/{}",
                cate_foundation::sha256_hex(path.as_bytes())
            ),
            name: name.into(),
            origin: SkillCatalogOrigin::Registered,
            source: Some(SkillSourceSpec {
                repo: "example/tools".into(),
                reference: Some("a".repeat(40)),
                path: Some(path.into()),
            }),
            stars: None,
            updated_at: None,
        })
        .collect();
        registered.sort_by(|left, right| left.id.cmp(&right.id));
        catalog
            .registered
            .snapshots
            .lock()
            .await
            .insert(SOURCE.into(), registered);
        let index = br#"{
            "generatedAt":"2099-10-01T00:00:00.000Z",
            "skills":[
                {"id":"test/pdf-tools","name":"PDF Tools","description":"Merge PDFs",
                 "provenance":"curated","source":{"repo":"Example/Tools","ref":"main","path":"pdf-tools"}},
                {"id":"test/pdf-viewer","name":"PDF Viewer","description":"View files",
                 "provenance":"curated","source":{"repo":"Example/Tools","ref":"main","path":"pdf-viewer"}},
                {"id":"test/merge-notes","name":"Merge Notes","description":"Merge text",
                 "provenance":"curated","source":{"repo":"Example/Tools","ref":"main","path":"merge-notes"}}
            ]
        }"#;
        let refreshed = catalog
            .curated
            .refresh_with(async { CuratedIndex::parse(index) })
            .await;
        assert_eq!(refreshed.status, Status::Refreshed);
        let pdf = catalog
            .catalog_page(SkillCatalogRequest {
                query: Some("PDF".into()),
                after: None,
            })
            .await
            .unwrap();
        assert_eq!(
            pdf.skills
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            [
                "pdf-merge",
                "pdf-read",
                "pdf-view",
                "pdf-import",
                "PDF Tools",
                "PDF Viewer",
            ]
        );

        let filtered = catalog
            .catalog_page(SkillCatalogRequest {
                query: Some("  PDF  merge  ".into()),
                after: None,
            })
            .await
            .unwrap();
        assert_eq!(
            filtered
                .skills
                .iter()
                .map(|skill| (skill.name.as_str(), skill.origin))
                .collect::<Vec<_>>(),
            [
                ("pdf-merge", SkillCatalogOrigin::Bundled),
                ("pdf-import", SkillCatalogOrigin::Registered),
                ("PDF Tools", SkillCatalogOrigin::Curated),
            ],
            "each origin applies every term, including terms in separate fields"
        );
    }

    #[tokio::test]
    async fn catalog_normalizes_case_variants_to_the_same_repository_identity() {
        let catalog = BundledSkills::open(None).await.unwrap();
        let index = br#"{
            "generatedAt":"2099-10-01T00:00:00.000Z",
            "skills":[
                {"id":"test/first","name":"First","provenance":"curated",
                 "source":{"repo":"Org/Repo","ref":"main","path":"first"}},
                {"id":"test/second","name":"Second","provenance":"curated",
                 "source":{"repo":"org/repo","ref":"main","path":"second"}},
                {"id":"test/third","name":"Third","provenance":"curated",
                 "source":{"repo":"Other/Source","ref":"main","path":"third"}}
            ]
        }"#;
        let refreshed = catalog
            .curated
            .refresh_with(async { CuratedIndex::parse(index) })
            .await;
        assert_eq!(refreshed.status, Status::Refreshed);
        let all_repositories = || SkillCatalogRequest {
            query: None,
            after: None,
        };
        let all = catalog.catalog_page(all_repositories()).await.unwrap();
        assert_eq!(all.skills.len(), 3);
        assert_eq!(
            all.skills
                .iter()
                .map(|skill| skill.source.as_ref().unwrap().repo.as_str())
                .collect::<std::collections::BTreeSet<_>>(),
            ["org/repo", "other/source"].into()
        );
        let filtered = catalog
            .catalog_page(SkillCatalogRequest {
                query: Some("ORG/REPO".into()),
                after: None,
            })
            .await
            .unwrap();
        assert_eq!(
            filtered
                .skills
                .iter()
                .map(|skill| (
                    skill.id.as_str(),
                    skill.source.as_ref().unwrap().repo.as_str()
                ))
                .collect::<Vec<_>>(),
            [("test/first", "org/repo"), ("test/second", "org/repo")]
        );
        assert_eq!(catalog.catalog_page(all_repositories()).await.unwrap(), all);
    }

    #[tokio::test]
    async fn curated_preview_revalidates_the_selected_source_after_refresh() {
        for (id, reference, expected) in [
            ("test/fresh-skill", "main", Some(RpcErrorCode::Gone)),
            ("cate/cate-cli", "release", Some(RpcErrorCode::Conflict)),
            ("cate/cate-cli", "main", None),
        ] {
            let catalog = BundledSkills::open(None).await.unwrap();
            let request = SkillPreviewRequest {
                id: "cate/cate-cli".into(),
            };
            let index = serde_json::json!({
                "generatedAt": "2099-10-01T00:00:00.000Z",
                "skills": [{
                    "id": id,
                    "name": "Cate CLI",
                    "description": "Refreshed catalog description",
                    "provenance": "curated",
                    "source": {"repo": "0-ai-ug/cate", "ref": reference, "path": "skills/cate-cli"}
                }]
            })
            .to_string();
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, resume) = tokio::sync::oneshot::channel();
            let preview = catalog.preview_with(request.clone(), |url| async move {
                assert_eq!(
                    url.query_pairs().next(),
                    Some(("ref".into(), "main".into()))
                );
                started.send(()).unwrap();
                resume.await.unwrap();
                Ok(b"# Held preview\n".to_vec())
            });
            let refresh = async {
                ready.await.unwrap();
                let report = catalog
                    .curated
                    .refresh_with(async { CuratedIndex::parse(index.as_bytes()) })
                    .await;
                assert_eq!(report.status, Status::Refreshed);
                release.send(()).unwrap();
            };
            let (result, ()) = tokio::join!(preview, refresh);
            match expected {
                Some(code) => assert_eq!(result.unwrap_err().code, code),
                None => assert_eq!(result.unwrap().markdown, "# Held preview\n"),
            }
            if reference == "release" {
                let fresh = catalog
                    .preview_with(request, |url| async move {
                        assert_eq!(
                            url.query_pairs().next(),
                            Some(("ref".into(), reference.into()))
                        );
                        Ok(b"# Current preview\n".to_vec())
                    })
                    .await
                    .unwrap();
                assert_eq!(fresh.origin, SkillCatalogOrigin::Curated);
                assert_eq!(fresh.markdown, "# Current preview\n");
            }
        }
    }

    #[tokio::test]
    async fn curated_download_rejects_redirects_and_oversized_bodies() {
        async fn serve(response: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/index.json", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                assert_ne!(stream.read(&mut request).await.unwrap(), 0);
                stream.write_all(&response).await.unwrap();
            });
            (url, server)
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap();
        let mut valid = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            NEW_INDEX.len()
        )
        .into_bytes();
        valid.extend_from_slice(NEW_INDEX);
        let (url, server) = serve(valid).await;
        assert_eq!(download(&client, &url).await.unwrap().entries.len(), 1);
        server.await.unwrap();
        for denied in [
            b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\n\r\n".to_vec(),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                MAX_CURATED_SEED_BYTES + 1
            )
            .into_bytes(),
        ] {
            let (url, server) = serve(denied).await;
            assert!(download(&client, &url).await.is_err());
            server.await.unwrap();
        }
        let (url, server) = serve(
            b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 19\r\nContent-Length: 0\r\n\r\n"
                .to_vec(),
        )
        .await;
        let response = client.get(url).send().await.unwrap();
        assert!(matches!(
            http::read_body(response, MAX_CURATED_SEED_BYTES).await,
            Err(http::DownloadError::RateLimited(delay)) if delay == Duration::from_secs(19)
        ));
        server.await.unwrap();
    }
}
