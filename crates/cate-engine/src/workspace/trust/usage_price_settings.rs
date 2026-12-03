use super::{TrustError, TrustHandle};
use crate::agent_usage::price_file;
use cate_protocol::{
    RpcError, RpcErrorCode,
    agent_rpc::{UsagePriceChange, UsagePriceSettings},
    trust_rpc::TrustHealth,
};
use std::path::Path;

impl TrustHandle {
    pub(crate) async fn usage_price_settings(&self) -> Result<UsagePriceSettings, RpcError> {
        self.usage_price_work(price_file::settings).await
    }

    pub(crate) async fn set_usage_price(
        &self,
        change: UsagePriceChange,
    ) -> Result<UsagePriceSettings, RpcError> {
        self.usage_price_work(move |directory| price_file::set(directory, change))
            .await
    }

    async fn usage_price_work(
        &self,
        work: impl FnOnce(&Path) -> Result<UsagePriceSettings, RpcError> + Send + 'static,
    ) -> Result<UsagePriceSettings, RpcError> {
        self.process_work_with_capacity(true, move |inner, state| {
            let denied = || RpcError {
                code: RpcErrorCode::Unauthorized,
                message: "trusted workspace required for usage prices".into(),
            };
            let current = inner.verify(state).map_err(|_| denied())?;
            if !current.trusted || !current.decided || current.health != TrustHealth::Ready {
                return Err(denied());
            }
            inner.verify_process_root(state).map_err(|_| denied())?;
            let result = work(inner._endpoint.paths().directory());
            inner.verify_process_root(state).map_err(|_| denied())?;
            result
        })
        .await
        .map_err(|cause| RpcError {
            code: if cause == TrustError::Stopped {
                RpcErrorCode::Gone
            } else {
                RpcErrorCode::Internal
            },
            message: "workspace usage price worker unavailable".into(),
        })?
    }
}
