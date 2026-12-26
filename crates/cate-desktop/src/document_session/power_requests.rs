use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    runtime_rpc::{
        LifetimeActivityChange, LifetimeChange, LifetimeCursor, LifetimePolicy, PollLifetimePolicy,
        PollPowerStatus, PowerChange, PowerCursor, PowerStatus, SetAlwaysAvailable, SetKeepAwake,
        SetKeepScreenOn, SetLid, SetLifetimeActivity, SetWorkspaceSetting, WorkspaceSettingChange,
        WorkspaceSettingsCursor,
    },
};

pub(super) type PowerRequests = SettingRequests<PowerStatus>;
pub(super) type LifetimeRequests = SettingRequests<LifetimePolicy>;
pub(super) type WorkspaceSettingsRequests =
    SettingRequests<cate_protocol::runtime_rpc::WorkspaceSettings>;

pub(super) struct SettingRequests<M: RpcMethod> {
    next: u64,
    queued: Option<(Message, bool)>,
    pending: Option<(u64, bool)>,
    cancel: Option<u64>,
    result: Option<(Result<M::Output, RpcError>, bool)>,
}

impl<M: RpcMethod> Default for SettingRequests<M> {
    fn default() -> Self {
        Self {
            next: 0,
            queued: None,
            pending: None,
            cancel: None,
            result: None,
        }
    }
}

impl PowerRequests {
    pub(super) fn observe(&mut self, after: Option<PowerCursor>) -> bool {
        match after {
            Some(after) => self.queue::<PollPowerStatus>(&after, true),
            None => self.queue::<PowerStatus>(&(), true),
        }
    }

    pub(super) fn change(&mut self, change: &PowerChange) -> bool {
        self.cancel_observation();
        self.queue::<SetKeepAwake>(change, false)
    }

    pub(super) fn keep_screen_on(&mut self, on: bool) -> bool {
        self.cancel_observation();
        self.queue::<SetKeepScreenOn>(&on, false)
    }

    pub(super) fn run_with_lid_closed(&mut self, on: bool) -> bool {
        self.cancel_observation();
        self.queue::<SetLid>(&on, false)
    }
}

impl LifetimeRequests {
    pub(super) fn observe(&mut self, after: Option<LifetimeCursor>) -> bool {
        match after {
            Some(after) => self.queue::<PollLifetimePolicy>(&after, true),
            None => self.queue::<LifetimePolicy>(&(), true),
        }
    }

    pub(super) fn change_availability(&mut self, change: &LifetimeChange) -> bool {
        self.cancel_observation();
        self.queue::<SetAlwaysAvailable>(change, false)
    }

    pub(super) fn change_activity(&mut self, change: &LifetimeActivityChange) -> bool {
        self.cancel_observation();
        self.queue::<SetLifetimeActivity>(change, false)
    }
}

impl WorkspaceSettingsRequests {
    pub(super) fn observe(&mut self, after: Option<WorkspaceSettingsCursor>) -> bool {
        match after {
            Some(after) => {
                self.queue::<cate_protocol::runtime_rpc::PollWorkspaceSettings>(&after, true)
            }
            None => self.queue::<cate_protocol::runtime_rpc::WorkspaceSettings>(&(), true),
        }
    }

    pub(super) fn set(&mut self, change: &WorkspaceSettingChange) -> bool {
        self.cancel_observation();
        self.queue::<SetWorkspaceSetting>(change, false)
    }
}

impl<M: RpcMethod> SettingRequests<M> {
    pub(super) fn cancel_observation(&mut self) {
        if self
            .queued
            .as_ref()
            .is_some_and(|(_, observing)| *observing)
        {
            self.queued = None;
        }
        if let Some((id, true)) = self.pending {
            self.pending = None;
            self.cancel = Some(id);
        }
        if matches!(self.result, Some((_, true))) {
            self.result = None;
        }
    }

    fn queue<R: RpcMethod<Output = M::Output>>(
        &mut self,
        params: &R::Params,
        observing: bool,
    ) -> bool {
        if self.queued.is_some() || self.pending.is_some() || self.result.is_some() {
            return false;
        }
        let Some((id, message)) = self
            .next
            .checked_add(1)
            .and_then(|id| R::request(id, params).ok().map(|message| (id, message)))
        else {
            return false;
        };
        self.next = id;
        self.queued = Some((message, observing));
        true
    }

    pub(super) fn take_result(&mut self) -> Option<Result<M::Output, RpcError>> {
        self.result.take().map(|(result, _)| result)
    }

    /// The result and whether it answered an observation, not a change.
    pub(super) fn take_reply(&mut self) -> Option<(Result<M::Output, RpcError>, bool)> {
        self.result.take()
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let (message, observing) = self.queued.take()?;
        let Message::Request { id, .. } = &message else {
            unreachable!("setting queue holds a request")
        };
        self.pending = Some((*id, observing));
        Some(message)
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        let Some((pending, observing)) = self.pending else {
            return;
        };
        if pending != id {
            return;
        }
        self.pending = None;
        let result = match reply {
            Reply::Ok(value) => M::decode_output(value).map_err(|_| RpcError {
                code: RpcErrorCode::Internal,
                message: "invalid workspace setting snapshot".into(),
            }),
            Reply::Error(error) => Err(error),
        };
        self.result = Some((result, observing));
    }

    pub(super) fn expire(&mut self, id: u64) {
        if let Some((pending, observing)) = self.pending
            && pending == id
        {
            self.pending = None;
            self.cancel = Some(id);
            self.result = Some((
                Err(RpcError {
                    code: RpcErrorCode::DeadlineExceeded,
                    message: "workspace setting request expired".into(),
                }),
                observing,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::EpochId;
    use cate_protocol::runtime_rpc::{
        KeepAwake, LifetimeActivity, LifetimeSnapshot, POLL_LIFETIME_POLICY, POLL_POWER_STATUS,
        PowerSnapshot, SET_ALWAYS_AVAILABLE, SET_KEEP_AWAKE, SET_LIFETIME_ACTIVITY,
    };

    #[test]
    fn lifetime_settings_reuse_exact_observation_and_mutation_fences() {
        let mut requests = LifetimeRequests::default();
        let before = LifetimeSnapshot {
            epoch: EpochId::new("lifetime-fixture").unwrap(),
            revision: 2,
            always_available: false,
            activity: LifetimeActivity::default(),
        };
        assert!(requests.observe(Some(before.cursor())));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 1, method, .. }) if method == POLL_LIFETIME_POLICY
        ));
        let availability = LifetimeChange {
            epoch: before.epoch.clone(),
            expected_revision: before.revision,
            always_available: true,
        };
        assert!(requests.change_availability(&availability));
        assert_eq!(requests.take_request(), Some(Message::Cancel { id: 1 }));
        let Some(Message::Request {
            id: 2,
            method,
            params,
        }) = requests.take_request()
        else {
            panic!("missing lifetime availability change");
        };
        assert_eq!(method, SET_ALWAYS_AVAILABLE);
        assert_eq!(
            SetAlwaysAvailable::decode_params(params).unwrap(),
            availability
        );
        requests.receive(1, PollLifetimePolicy::reply(&before).unwrap());
        assert!(requests.take_result().is_none());
        let after = LifetimeSnapshot {
            always_available: true,
            revision: 3,
            ..before
        };
        requests.cancel_observation();
        requests.receive(2, SetAlwaysAvailable::reply(&after).unwrap());
        assert_eq!(requests.take_result(), Some(Ok(after.clone())));
        let activity = LifetimeActivityChange {
            epoch: after.epoch,
            expected_revision: after.revision,
            activity: LifetimeActivity {
                agents: true,
                commands: false,
                clients: true,
            },
        };
        assert!(requests.change_activity(&activity));
        let Some(Message::Request {
            id: 3,
            method,
            params,
        }) = requests.take_request()
        else {
            panic!("missing lifetime activity change");
        };
        assert_eq!(method, SET_LIFETIME_ACTIVITY);
        assert_eq!(
            SetLifetimeActivity::decode_params(params).unwrap(),
            activity
        );
    }

    fn snapshot(mode: KeepAwake, revision: u64) -> PowerSnapshot {
        PowerSnapshot {
            epoch: EpochId::new("power-fixture").unwrap(),
            revision,
            supported: true,
            mode,
            expires_at_ms: None,
            automatic: false,
            keep_screen_on: false,
            can_keep_screen_on: true,
            lid: None,
            lid_refusal: None,
        }
    }

    #[test]
    fn power_change_retires_exact_poll_and_stale_reply() {
        let mut owner = PowerRequests::default();
        let before = snapshot(KeepAwake::Off, 0);
        let after = snapshot(KeepAwake::UntilStopped, 1);
        assert!(owner.observe(Some(before.cursor())));
        assert!(matches!(
            owner.take_request(),
            Some(Message::Request { id: 1, method, .. }) if method == POLL_POWER_STATUS
        ));
        let change = PowerChange {
            epoch: before.epoch.clone(),
            expected_revision: before.revision,
            mode: after.mode,
        };
        assert!(owner.change(&change));
        assert_eq!(owner.take_request(), Some(Message::Cancel { id: 1 }));
        let Some(Message::Request {
            id: 2,
            method,
            params,
        }) = owner.take_request()
        else {
            panic!("missing power mutation");
        };
        assert_eq!(method, SET_KEEP_AWAKE);
        assert_eq!(SetKeepAwake::decode_params(params).unwrap(), change);
        owner.cancel_observation();
        assert!(owner.take_request().is_none());
        owner.receive(1, PollPowerStatus::reply(&before).unwrap());
        assert!(owner.take_result().is_none());
        owner.receive(2, SetKeepAwake::reply(&after).unwrap());
        assert_eq!(owner.take_result(), Some(Ok(after)));
    }

    #[test]
    fn power_status_closure_and_expiry_release_the_request_slot() {
        let mut owner = PowerRequests::default();
        assert!(owner.observe(None));
        owner.cancel_observation();
        assert!(owner.take_request().is_none());
        assert!(owner.observe(None));
        assert!(matches!(
            owner.take_request(),
            Some(Message::Request { id: 2, .. })
        ));
        owner.expire(2);
        assert_eq!(owner.take_request(), Some(Message::Cancel { id: 2 }));
        assert!(
            matches!(owner.take_result(), Some(Err(error)) if error.code == RpcErrorCode::DeadlineExceeded)
        );
        assert!(owner.observe(None));
        assert!(matches!(
            owner.take_request(),
            Some(Message::Request { id: 3, .. })
        ));
        owner.receive(3, PowerStatus::reply(&snapshot(KeepAwake::Off, 0)).unwrap());
        owner.cancel_observation();
        assert!(owner.take_result().is_none());
    }

    #[test]
    fn workspace_settings_poll_yields_to_an_edit_and_tags_its_reply() {
        use cate_protocol::runtime_rpc::{
            POLL_WORKSPACE_SETTINGS, SET_WORKSPACE_SETTING, WORKSPACE_SETTINGS,
            WorkspaceSettingsFeed,
        };
        let epoch = EpochId::new("settings-fixture").unwrap();
        let mut requests = WorkspaceSettingsRequests::default();
        assert!(requests.observe(None));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 1, method, .. }) if method == WORKSPACE_SETTINGS
        ));
        let snapshot = WorkspaceSettingsFeed::Snapshot {
            epoch: epoch.clone(),
            revision: 0,
            values: Default::default(),
        };
        requests.receive(
            1,
            cate_protocol::runtime_rpc::WorkspaceSettings::reply(&snapshot).unwrap(),
        );
        assert_eq!(requests.take_reply(), Some((Ok(snapshot.clone()), true)));
        assert!(requests.observe(Some(snapshot.cursor())));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 2, method, .. }) if method == POLL_WORKSPACE_SETTINGS
        ));
        let change = WorkspaceSettingChange {
            key: "defaultShellPath".into(),
            value: serde_json::json!("/bin/home"),
        };
        assert!(requests.set(&change));
        assert_eq!(requests.take_request(), Some(Message::Cancel { id: 2 }));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 3, method, .. }) if method == SET_WORKSPACE_SETTING
        ));
        let applied = WorkspaceSettingsFeed::Change {
            epoch,
            revision: 1,
            patch: [(change.key, change.value)].into_iter().collect(),
        };
        requests.receive(3, SetWorkspaceSetting::reply(&applied).unwrap());
        assert_eq!(requests.take_reply(), Some((Ok(applied), false)));
    }
}
