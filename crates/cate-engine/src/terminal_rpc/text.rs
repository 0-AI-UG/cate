use super::*;
use crate::{BulkCapture, BulkPublication, BulkPublisher};
#[derive(Default)]
pub(super) struct Reads {
    high_water: u64,
    last: Option<(rpc::TerminalTextReply, BulkPublication)>,
    busy: bool,
}
struct Job {
    reads: Arc<Mutex<Reads>>,
    publisher: BulkPublisher,
    request: rpc::TerminalTextRequest,
    open: Arc<AtomicBool>,
    _capture: BulkCapture,
}
impl Job {
    fn complete(self, result: Result<Vec<u8>, RpcErrorCode>) -> Reply {
        if !self.open.load(Ordering::Acquire) {
            return error(RpcErrorCode::Gone);
        }
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(e) => return error(e),
        };
        let publication = match self.publisher.publish_owned(bytes) {
            Ok(p) => p,
            Err(e) => return resource_error(e),
        };
        let reply = rpc::TerminalTextReply {
            request: self.request.clone(),
            content: publication.handle().clone(),
        };
        let output = rpc::CopyText::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal));
        let mut reads = self.reads.lock().unwrap_or_else(|p| p.into_inner());
        reads.high_water = self.request.read;
        reads.last = Some((reply, publication));
        output
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.reads.lock().unwrap_or_else(|p| p.into_inner()).busy = false;
    }
}
fn resource_error(e: crate::BulkResourceError) -> Reply {
    use crate::BulkResourceError as E;
    error(match e {
        E::Closed | E::Unavailable => RpcErrorCode::Gone,
        E::Unauthorized => RpcErrorCode::Unauthorized,
        _ => RpcErrorCode::ResourceExhausted,
    })
}
impl TerminalService {
    pub(super) async fn copy_text(&self, request: rpc::TerminalTextRequest) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest);
        }
        let Some(bulk) = &self.bulk else {
            return error(RpcErrorCode::Unauthorized);
        };
        let publisher = bulk.publisher();
        let job = {
            let mut reads = self.text_reads.lock().unwrap_or_else(|p| p.into_inner());
            if request.read <= reads.high_water {
                return match &reads.last {
                    Some((reply, _)) if reply.request == request => {
                        if publisher.available(&reply.content) {
                            rpc::CopyText::reply(reply)
                                .unwrap_or_else(|_| error(RpcErrorCode::Internal))
                        } else {
                            error(RpcErrorCode::Gone)
                        }
                    }
                    _ => error(RpcErrorCode::Conflict),
                };
            }
            if reads.busy {
                return error(RpcErrorCode::ResourceExhausted);
            }
            let capture = match publisher.capture() {
                Ok(c) => c,
                Err(e) => return resource_error(e),
            };
            reads.busy = true;
            Job {
                reads: self.text_reads.clone(),
                publisher,
                request: request.clone(),
                open: self.open.clone(),
                _capture: capture,
            }
        };
        match self
            .handle
            .capture_terminal_text_owned(request, move |result| job.complete(result))
            .await
        {
            Ok(reply) => reply,
            Err(e) => failure(e),
        }
    }
    pub(super) fn release_text(&self, handle: cate_protocol::BulkHandle) -> Reply {
        let Some(bulk) = &self.bulk else {
            return error(RpcErrorCode::Unauthorized);
        };
        match bulk.publisher().release(&handle) {
            Ok(released) => {
                rpc::ReleaseText::reply(&released).unwrap_or_else(|_| error(RpcErrorCode::Internal))
            }
            Err(e) => resource_error(e),
        }
    }
}
