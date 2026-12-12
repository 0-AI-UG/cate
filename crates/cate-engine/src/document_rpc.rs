use crate::{
    BulkPublication, BulkResourceError, BulkSession, DocumentHandle, DocumentInitial,
    browser_data_rpc::PageTitleAccess,
};
use cate_protocol::{
    DocumentFeedFailure, DocumentFeedItem, DocumentPollReply, DocumentPollRequest,
    DocumentResumeRequest, DocumentResumeState, DocumentResumed, DocumentRpcResult,
    DocumentSubscribed, DocumentUploadRequest, Message, MethodSpec, Reply, RpcError, RpcErrorCode,
    RpcMethod, api, document_rpc as rpc,
};
use cate_transport::{Frame, RpcRequest, RpcService, encode};
use serde::Serialize;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};

/// One per connection. Admission/scope enforcement belongs to the RPC session.
/// Construction starts no resources; subscriptions are explicit operations.
pub struct DocumentService {
    document: DocumentHandle,
    feeds: Mutex<Feeds>,
    bulk: Option<Arc<BulkSession>>,
    uploads: AsyncMutex<Uploads>,
    page_titles: Option<PageTitleAccess>,
}
#[derive(Default)]
struct Uploads {
    high_water: u64,
    grant: Option<(DocumentUploadRequest, BulkPublication)>,
}
#[derive(Default)]
struct Feeds {
    high_water: u64,
    slot: Option<Arc<Slot>>,
}
struct Slot {
    id: u64,
    feed: AsyncMutex<Feed>,
    stopped: watch::Sender<bool>,
}
struct Feed {
    id: u64,
    resume: Option<DocumentResumeRequest>,
    cursor: u64,
    initial: Option<(Reply, Option<BulkPublication>)>,
    last: Option<Reply>,
    last_publication: Option<BulkPublication>,
    pending: Option<Arc<DocumentPollReply>>,
    terminal: bool,
    events: broadcast::Receiver<cate_protocol::DocumentEvent>,
}

struct Shared<T>(Arc<T>);
impl<T: Serialize> Serialize for Shared<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(serializer)
    }
}

fn error(code: RpcErrorCode, message: &str) -> Reply {
    Reply::Error(RpcError {
        code,
        message: message.into(),
    })
}
fn bounded(value: impl Serialize) -> Reply {
    match serde_json::to_value(value) {
        Ok(value) => {
            let reply = Reply::Ok(value);
            // Reserve the largest request ID, so a cached response remains
            // sendable under any later retry's connection-local RPC ID.
            if encode(&Frame::Control(Message::Response {
                id: u64::MAX,
                reply: reply.clone(),
            }))
            .is_ok()
            {
                reply
            } else {
                error(
                    RpcErrorCode::ResourceExhausted,
                    "document response requires bulk transport",
                )
            }
        }
        Err(_) => error(RpcErrorCode::Internal, "could not encode document response"),
    }
}
fn bounded_output<M: RpcMethod>(value: &M::Output) -> Reply {
    bounded(value)
}

async fn apply_mutation(
    document: &DocumentHandle,
    page_titles: Option<&PageTitleAccess>,
    mutation: cate_protocol::DocumentMutation,
) -> DocumentRpcResult<cate_protocol::DocumentAck> {
    match page_titles {
        Some(access) => access.apply(document, mutation).await,
        None => document.apply(mutation).await,
    }
    .into()
}

impl DocumentService {
    pub(crate) fn handle(&self) -> &DocumentHandle {
        &self.document
    }

    pub fn new(document: DocumentHandle) -> Self {
        Self {
            document,
            feeds: Mutex::new(Feeds::default()),
            bulk: None,
            uploads: AsyncMutex::new(Uploads::default()),
            page_titles: None,
        }
    }

    /// The admitted control service retains the resource owner for its lifetime.
    /// This mode captures subscription snapshots off the interaction executor.
    pub fn with_bulk(document: DocumentHandle, bulk: BulkSession) -> Self {
        Self::with_shared_bulk(document, Arc::new(bulk))
    }

    pub(crate) fn with_shared_bulk(document: DocumentHandle, bulk: Arc<BulkSession>) -> Self {
        Self {
            document,
            feeds: Mutex::new(Feeds::default()),
            bulk: Some(bulk),
            uploads: AsyncMutex::new(Uploads::default()),
            page_titles: None,
        }
    }

    pub(crate) fn with_page_titles(mut self, access: Option<PageTitleAccess>) -> Self {
        self.page_titles = access;
        self
    }

    async fn prepare_upload(&self, request: DocumentUploadRequest) -> Reply {
        if request.upload == 0 || request.length == 0 {
            return error(
                RpcErrorCode::InvalidRequest,
                "upload ID and length must be positive",
            );
        }
        if request.length > rpc::MAX_DOCUMENT_UPLOAD_BYTES {
            return error(
                RpcErrorCode::ResourceExhausted,
                "document upload exceeds its byte limit",
            );
        }
        let Some(bulk) = &self.bulk else {
            return error(
                RpcErrorCode::ResourceExhausted,
                "document uploads are unavailable",
            );
        };
        let mut uploads = match self.uploads.try_lock() {
            Ok(uploads) => uploads,
            Err(_) => {
                return error(
                    RpcErrorCode::Conflict,
                    "another upload preparation is pending",
                );
            }
        };
        if request.upload <= uploads.high_water {
            if let Some((previous, publication)) = &uploads.grant
                && previous == &request
                && bulk.publisher().available(publication.handle())
            {
                return bounded_output::<rpc::PrepareUpload>(&DocumentRpcResult::Value(
                    publication.handle().clone(),
                ));
            }
            return error(
                RpcErrorCode::Conflict,
                "upload ID already used or grant released",
            );
        }
        let capture = match bulk.publisher().capture() {
            Ok(capture) => capture,
            Err(_) => {
                return error(
                    RpcErrorCode::ResourceExhausted,
                    "upload worker capacity unavailable",
                );
            }
        };
        let publication = match capture.reserve_upload(request.length, request.sha256).await {
            Ok(publication) => publication,
            Err(_) => return error(RpcErrorCode::ResourceExhausted, "upload reservation failed"),
        };
        let reply = bounded_output::<rpc::PrepareUpload>(&DocumentRpcResult::Value(
            publication.handle().clone(),
        ));
        if matches!(reply, Reply::Error(_)) {
            return reply;
        }
        uploads.high_water = request.upload;
        uploads.grant = Some((request, publication));
        reply
    }

    async fn apply_upload(&self, handle: cate_protocol::BulkHandle) -> Reply {
        if handle.descriptor.length > rpc::MAX_DOCUMENT_UPLOAD_BYTES {
            return error(
                RpcErrorCode::ResourceExhausted,
                "document upload exceeds its byte limit",
            );
        }
        let Some(bulk) = &self.bulk else {
            return error(
                RpcErrorCode::ResourceExhausted,
                "document uploads are unavailable",
            );
        };
        let uploaded = {
            let uploads = match self.uploads.try_lock() {
                Ok(uploads) => uploads,
                Err(_) => {
                    return error(
                        RpcErrorCode::Conflict,
                        "another upload preparation is pending",
                    );
                }
            };
            if !uploads
                .grant
                .as_ref()
                .is_some_and(|(_, publication)| publication.handle() == &handle)
            {
                return error(
                    RpcErrorCode::Gone,
                    "upload grant unavailable to this control owner",
                );
            }
            match bulk.publisher().uploaded(&handle) {
                Ok(uploaded) => uploaded,
                Err(BulkResourceError::Busy) => {
                    return error(RpcErrorCode::Conflict, "upload is not complete");
                }
                Err(_) => return error(RpcErrorCode::Gone, "upload grant expired or released"),
            }
        };
        let capture = match bulk.publisher().capture() {
            Ok(capture) => capture,
            Err(_) => {
                return error(
                    RpcErrorCode::ResourceExhausted,
                    "upload worker capacity unavailable",
                );
            }
        };
        let document = self.document.clone();
        let page_titles = self.page_titles.clone();
        let runtime = tokio::runtime::Handle::current();
        match capture
            .process_uploaded(uploaded, move |bytes| {
                let mutation =
                    match cate_protocol::decode_json::<<rpc::Apply as RpcMethod>::Params>(bytes) {
                        Ok(mutation) => mutation,
                        Err(_) => {
                            return error(
                                RpcErrorCode::InvalidRequest,
                                "invalid uploaded document mutation",
                            );
                        }
                    };
                // Keep the bounded worker and input lease through preflight, queue
                // admission and the actual owner reply, even if this RPC is cancelled.
                bounded_output::<rpc::ApplyUpload>(&runtime.block_on(apply_mutation(
                    &document,
                    page_titles.as_ref(),
                    mutation,
                )))
            })
            .await
        {
            Ok(reply) => reply,
            Err(_) => error(RpcErrorCode::ResourceExhausted, "upload worker unavailable"),
        }
    }

    async fn subscribe(&self, id: u64, resume: Option<DocumentResumeRequest>) -> Reply {
        if id == 0 {
            return error(
                RpcErrorCode::InvalidRequest,
                "subscription ID must be positive",
            );
        }
        // Reserve only by holding this short synchronous mutex after native
        // subscription attachment. No mutex is held over the owner await.
        {
            let feeds = match self.feeds.lock() {
                Ok(feeds) => feeds,
                Err(_) => return error(RpcErrorCode::Internal, "subscription state poisoned"),
            };
            if id <= feeds.high_water {
                return self.repeat_subscription(&feeds, id, &resume);
            }
        }
        let capture = match &self.bulk {
            Some(bulk) => match bulk.publisher().capture() {
                Ok(capture) => Some(capture),
                Err(_) => {
                    return error(
                        RpcErrorCode::ResourceExhausted,
                        "snapshot capture capacity unavailable",
                    );
                }
            },
            None => None,
        };
        let (initial, events) = if let Some(request) = &resume {
            match self
                .document
                .resume(request.epoch.clone(), request.after)
                .await
            {
                Ok(subscription) => (subscription.initial, subscription.events),
                Err(error) => {
                    return bounded_output::<rpc::Resume>(&DocumentRpcResult::Rejected(error));
                }
            }
        } else {
            match self.document.subscribe().await {
                Ok(subscription) => (
                    DocumentInitial::Snapshot(subscription.snapshot),
                    subscription.events,
                ),
                Err(error) => {
                    return bounded_output::<rpc::Subscribe>(&DocumentRpcResult::Rejected(error));
                }
            }
        };
        // Both variants serialize through shared immutable data in the capture
        // worker; no full document or retained batch clone is made here.
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Captured {
            Subscribed(DocumentSubscribed<Shared<cate_protocol::DocumentSnapshot>>),
            Resumed(
                DocumentResumed<
                    Shared<cate_protocol::DocumentSnapshot>,
                    Shared<cate_protocol::DocumentChanges>,
                >,
            ),
        }
        let captured = match (resume.is_some(), initial) {
            (false, DocumentInitial::Snapshot(snapshot)) => {
                Captured::Subscribed(DocumentSubscribed {
                    subscription: id,
                    snapshot: Shared(snapshot),
                })
            }
            (true, DocumentInitial::Snapshot(snapshot)) => Captured::Resumed(DocumentResumed {
                subscription: id,
                state: DocumentResumeState::Snapshot(Shared(snapshot)),
            }),
            (true, DocumentInitial::Changes(changes)) => Captured::Resumed(DocumentResumed {
                subscription: id,
                state: DocumentResumeState::Changes(Shared(changes)),
            }),
            (false, DocumentInitial::Changes(_)) => {
                unreachable!("ordinary subscribe captures a snapshot")
            }
        };
        let (reply, publication) = if let Some(capture) = capture {
            let publication = match capture.publish_json(captured).await {
                Ok(publication) => publication,
                Err(_) => {
                    return error(
                        RpcErrorCode::ResourceExhausted,
                        "subscription capture failed",
                    );
                }
            };
            (
                if resume.is_some() {
                    bounded_output::<rpc::Resume>(&DocumentRpcResult::Bulk(
                        publication.handle().clone(),
                    ))
                } else {
                    bounded_output::<rpc::Subscribe>(&DocumentRpcResult::Bulk(
                        publication.handle().clone(),
                    ))
                },
                Some(publication),
            )
        } else {
            (bounded(DocumentRpcResult::Value(captured)), None)
        };
        if matches!(reply, Reply::Error(_)) {
            return reply;
        }
        let mut feeds = match self.feeds.lock() {
            Ok(feeds) => feeds,
            Err(_) => return error(RpcErrorCode::Internal, "subscription state poisoned"),
        };
        if id <= feeds.high_water {
            return self.repeat_subscription(&feeds, id, &resume);
        }
        let (stopped, _) = watch::channel(false);
        let slot = Arc::new(Slot {
            id,
            stopped,
            feed: AsyncMutex::new(Feed {
                id,
                resume: resume.clone(),
                cursor: 0,
                initial: Some((reply.clone(), publication)),
                last: None,
                last_publication: None,
                pending: None,
                terminal: false,
                events,
            }),
        });
        if let Some(old) = feeds.slot.replace(slot) {
            old.stopped.send_replace(true);
        }
        feeds.high_water = id;
        reply
    }

    fn repeat_subscription(
        &self,
        feeds: &Feeds,
        id: u64,
        resume: &Option<DocumentResumeRequest>,
    ) -> Reply {
        if let Some(slot) = &feeds.slot
            && let Ok(feed) = slot.feed.try_lock()
            && feed.id == id
            && &feed.resume == resume
            && let Some(initial) = &feed.initial
        {
            if initial.1.as_ref().is_some_and(|publication| {
                !self
                    .bulk
                    .as_ref()
                    .is_some_and(|bulk| bulk.publisher().available(publication.handle()))
            }) {
                return error(
                    RpcErrorCode::Conflict,
                    "snapshot ticket expired or released; allocate a higher ID",
                );
            }
            return initial.0.clone();
        }
        error(
            RpcErrorCode::Conflict,
            "subscription ID already used; allocate a higher ID",
        )
    }

    async fn poll(&self, request: DocumentPollRequest) -> Reply {
        let slot = {
            let feeds = match self.feeds.lock() {
                Ok(feeds) => feeds,
                Err(_) => return error(RpcErrorCode::Internal, "subscription state poisoned"),
            };
            let Some(slot) = &feeds.slot else {
                return error(RpcErrorCode::Gone, "subscription is closed");
            };
            slot.clone()
        };
        let mut feed = match slot.feed.try_lock() {
            Ok(feed) => feed,
            Err(_) => {
                return error(
                    RpcErrorCode::Conflict,
                    "another subscription operation is pending",
                );
            }
        };
        if feed.id != request.subscription {
            return error(RpcErrorCode::Gone, "subscription is closed");
        }
        if request.after.checked_add(1) == Some(feed.cursor)
            && let Some(last) = &feed.last
        {
            if feed.last_publication.as_ref().is_some_and(|publication| {
                !self
                    .bulk
                    .as_ref()
                    .is_some_and(|bulk| bulk.publisher().available(publication.handle()))
            }) {
                return error(
                    RpcErrorCode::Gone,
                    "event ticket expired or released; resubscribe",
                );
            }
            return last.clone();
        }
        if request.after != feed.cursor {
            return error(RpcErrorCode::Conflict, "invalid document feed cursor");
        }
        if feed.terminal {
            return error(RpcErrorCode::Gone, "subscription requires a fresh snapshot");
        }
        let mut stopped = slot.stopped.subscribe();
        if feed.pending.is_none() {
            let item = tokio::select! {
                biased;
                _ = stopped.wait_for(|value| *value) => return error(RpcErrorCode::Gone, "subscription is closed"),
                result = tokio::time::timeout(Duration::from_secs(25), feed.events.recv()) => match result {
                    Ok(Ok(event)) => DocumentFeedItem::Event(event),
                    Ok(Err(broadcast::error::RecvError::Lagged(missed))) => DocumentFeedItem::ResyncRequired(DocumentFeedFailure::Lagged { missed }),
                    Ok(Err(broadcast::error::RecvError::Closed)) => DocumentFeedItem::ResyncRequired(DocumentFeedFailure::Stopped),
                    Err(_) => return bounded_output::<rpc::Poll>(&DocumentPollReply { subscription:feed.id, cursor:feed.cursor, item:DocumentFeedItem::Idle }),
                }
            };
            let Some(cursor) = feed.cursor.checked_add(1) else {
                feed.terminal = true;
                return error(RpcErrorCode::Gone, "document feed cursor exhausted");
            };
            // Commit consumption before any capture await. Cancelled handlers
            // leave this exact event/cursor available for the same poll retry.
            feed.pending = Some(Arc::new(DocumentPollReply {
                subscription: feed.id,
                cursor,
                item,
            }));
        }
        let payload = feed.pending.as_ref().expect("pending delivery").clone();
        let mut reply = bounded_output::<rpc::Poll>(payload.as_ref());
        let mut publication = None;
        let mut oversized = matches!(reply, Reply::Error(_));
        if oversized && let Some(bulk) = &self.bulk {
            let capture = match bulk.publisher().capture() {
                Ok(capture) => capture,
                Err(_) => {
                    return error(
                        RpcErrorCode::ResourceExhausted,
                        "event capture capacity unavailable",
                    );
                }
            };
            let captured = tokio::select! {
                biased;
                _ = stopped.wait_for(|value| *value) => return error(RpcErrorCode::Gone, "subscription is closed"),
                result = capture.publish_json(Shared(payload.clone())) => result,
            };
            let captured = match captured {
                Ok(captured) => captured,
                Err(_) => return error(RpcErrorCode::ResourceExhausted, "event capture failed"),
            };
            reply = bounded_output::<rpc::Poll>(&DocumentPollReply {
                subscription: feed.id,
                cursor: payload.cursor,
                item: DocumentFeedItem::Bulk(captured.handle().clone()),
            });
            publication = Some(captured);
            oversized = matches!(reply, Reply::Error(_));
        }
        if oversized {
            reply = bounded_output::<rpc::Poll>(&DocumentPollReply {
                subscription: feed.id,
                cursor: payload.cursor,
                item: DocumentFeedItem::ResyncRequired(DocumentFeedFailure::TooLarge),
            });
        }
        feed.cursor = payload.cursor;
        feed.initial = None;
        feed.terminal = oversized || matches!(payload.item, DocumentFeedItem::ResyncRequired(_));
        feed.last = Some(reply.clone());
        feed.last_publication = publication;
        feed.pending = None;
        reply
    }

    fn unsubscribe(&self, id: u64) -> Reply {
        let mut feeds = match self.feeds.lock() {
            Ok(feeds) => feeds,
            Err(_) => return error(RpcErrorCode::Internal, "subscription state poisoned"),
        };
        // Slot identity is outside the long-poll mutex, so unsubscribe must be
        // able to stop an active poll without waiting for its read deadline.
        let matching = feeds.slot.as_ref().is_some_and(|slot| slot.id == id);
        if matching && let Some(slot) = feeds.slot.take() {
            slot.stopped.send_replace(true);
        }
        bounded_output::<rpc::Unsubscribe>(&matching)
    }
}

impl RpcService for DocumentService {
    fn methods(&self) -> &'static [MethodSpec] {
        rpc::METHODS
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(error) => return Reply::Error(error),
        };
        match call {
            rpc::Call::Version(()) => {
                bounded_output::<api::Version>(&cate_protocol::VersionInfo::default())
            }
            rpc::Call::PrepareUpload(request) => self.prepare_upload(request).await,
            rpc::Call::ApplyUpload(handle) => self.apply_upload(handle).await,
            rpc::Call::Snapshot(()) => bounded_output::<rpc::Snapshot>(&DocumentRpcResult::from(
                self.document
                    .snapshot()
                    .await
                    .map(|snapshot| (*snapshot).clone()),
            )),
            rpc::Call::Apply(mutation) => bounded_output::<rpc::Apply>(
                &apply_mutation(&self.document, self.page_titles.as_ref(), mutation).await,
            ),
            rpc::Call::PrepareClose(request) => bounded_output::<rpc::PrepareClose>(
                &DocumentRpcResult::from(self.document.prepare_close(request.panels).await),
            ),
            rpc::Call::Flush(()) => {
                bounded_output::<rpc::Flush>(&DocumentRpcResult::from(self.document.flush().await))
            }
            rpc::Call::Subscribe(request) => self.subscribe(request.subscription, None).await,
            rpc::Call::Resume(request) => self.subscribe(request.subscription, Some(request)).await,
            rpc::Call::Poll(request) => self.poll(request).await,
            rpc::Call::ReleaseBulk(handle) => match &self.bulk {
                Some(bulk) => match bulk.publisher().release(&handle) {
                    Ok(released) => bounded_output::<rpc::ReleaseBulk>(&released),
                    Err(_) => error(RpcErrorCode::Internal, "bulk release failed"),
                },
                None => bounded_output::<rpc::ReleaseBulk>(&false),
            },
            rpc::Call::Unsubscribe(request) => self.unsubscribe(request.subscription),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, path::Path};
    struct Guard;
    impl crate::DocumentGuard for Guard {
        fn check(&self, _: cate_model::Change<'_>) -> Result<(), cate_model::DocumentError> {
            Ok(())
        }
    }
    #[test]
    fn idle_polls_preserve_the_cursor_and_unsubscribe_interrupts_an_observed_pending_read() {
        tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().unwrap().block_on(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("project"); fs::create_dir(&root).unwrap();
            let owner = crate::EngineConfig::new(&root,&fixture.root().join("d")).unwrap()
                .acquire_local_endpoint().unwrap().start_document(Arc::new(Guard)).await.unwrap();
            let service = Arc::new(DocumentService::new(owner.handle.clone()));
            let initial = service.subscribe(1, None).await;
            assert!(matches!(initial,Reply::Ok(_)));
            // Native setup/load has finished. Only the feed's timer/receiver
            // contract uses a paused clock; this is not a native I/O timing gate.
            tokio::time::pause();
            let started = tokio::time::Instant::now();
            let idle = service.poll(DocumentPollRequest {subscription:1,after:0}).await;
            let Reply::Ok(value) = idle else {panic!("idle poll failed")};
            assert_eq!(serde_json::from_value::<DocumentPollReply>(value).unwrap(),DocumentPollReply {subscription:1,cursor:0,item:DocumentFeedItem::Idle});
            assert!((Duration::from_secs(25)..Duration::from_secs(26)).contains(&started.elapsed()));
            assert_eq!(service.subscribe(1, None).await,initial);
            let slot = service.feeds.lock().unwrap().slot.as_ref().unwrap().clone();
            let polling = service.clone();
            let pending = tokio::spawn(async move {polling.poll(DocumentPollRequest {subscription:1,after:0}).await});
            for _ in 0..64 { if slot.feed.try_lock().is_err() {break;} tokio::task::yield_now().await; }
            assert!(slot.feed.try_lock().is_err(), "poll must be waiting on the receiver");
            assert!(matches!(service.poll(DocumentPollRequest {subscription:1,after:0}).await,Reply::Error(error) if error.code == RpcErrorCode::Conflict));
            assert_eq!(service.unsubscribe(1),Reply::Ok(serde_json::json!(true)));
            let stopped = pending.await.unwrap();
            assert!(matches!(stopped,Reply::Error(error) if error.code == RpcErrorCode::Gone));
            owner.handle.shutdown().await.unwrap(); owner.task.await.unwrap().unwrap();
        });
    }
}
