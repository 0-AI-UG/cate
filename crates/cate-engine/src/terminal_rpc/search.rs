use super::*;

#[derive(Default)]
pub(super) struct Searches {
    last: Option<rpc::TerminalSearchReply>,
    busy: bool,
}
struct SearchJob {
    searches: Arc<Mutex<Searches>>,
    open: Arc<AtomicBool>,
}
impl SearchJob {
    fn complete(self, result: Result<rpc::TerminalSearchReply, RpcErrorCode>) -> Reply {
        if !self.open.load(Ordering::Acquire) {
            return error(RpcErrorCode::Gone);
        }
        match result {
            Err(e) => error(e),
            Ok(reply) => {
                let output =
                    rpc::Search::reply(&reply).unwrap_or_else(|_| error(RpcErrorCode::Internal));
                self.searches.lock().unwrap_or_else(|p| p.into_inner()).last = Some(reply);
                output
            }
        }
    }
}
impl Drop for SearchJob {
    fn drop(&mut self) {
        self.searches.lock().unwrap_or_else(|p| p.into_inner()).busy = false;
    }
}
impl TerminalService {
    pub(super) async fn search(&self, request: rpc::TerminalSearchRequest) -> Reply {
        if !request.valid() {
            return error(RpcErrorCode::InvalidRequest);
        }
        let job = {
            let mut searches = self.searches.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(last) = &searches.last {
                if last.request == request {
                    return rpc::Search::reply(last)
                        .unwrap_or_else(|_| error(RpcErrorCode::Internal));
                }
                if request.search <= last.request.search {
                    return error(RpcErrorCode::Conflict);
                }
            }
            if searches.busy {
                return error(RpcErrorCode::ResourceExhausted);
            }
            searches.busy = true;
            SearchJob {
                searches: self.searches.clone(),
                open: self.open.clone(),
            }
        };
        match self
            .handle
            .search_terminal_owned(request, move |result| job.complete(result))
            .await
        {
            Ok(reply) => reply,
            Err(e) => failure(e),
        }
    }
}
