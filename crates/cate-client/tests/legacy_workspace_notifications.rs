use cate_client::WorkspaceWarningRequests;
use cate_model::EpochId;
use cate_protocol::{
    Message, PersistenceProblem, RpcMethod,
    notification_rpc::{NotificationCursor, NotificationSnapshot, Poll, WorkspaceWarning},
};
use std::time::Instant;

fn poll(
    requests: &mut WorkspaceWarningRequests,
    now: Instant,
    after: Option<&NotificationCursor>,
) -> u64 {
    let Some(Message::Request { id, method, params }) = requests.take_request(now, true) else {
        panic!("missing workspace notification request");
    };
    assert_eq!(method, Poll::SPEC.name);
    assert_eq!(Poll::decode_params(params).unwrap().after.as_ref(), after);
    id
}

#[test]
fn workspace_notification_polls_follow_each_attachment_and_cancel_only_the_detached_one() {
    let now = Instant::now();
    let mut first = WorkspaceWarningRequests::default();
    let mut second = WorkspaceWarningRequests::default();
    let mut first_snapshot = NotificationSnapshot {
        cursor: NotificationCursor {
            epoch: EpochId::new("first-workspace").unwrap(),
            revision: 1,
        },
        warnings: vec![WorkspaceWarning::DocumentQuarantined],
        reset: Vec::new(),
        messages: Vec::new(),
    };
    let mut second_snapshot = NotificationSnapshot {
        cursor: NotificationCursor {
            epoch: EpochId::new("second-workspace").unwrap(),
            revision: 1,
        },
        warnings: vec![WorkspaceWarning::DocumentPersistenceBlocked {
            problem: PersistenceProblem::ExternalEdit,
        }],
        reset: Vec::new(),
        messages: Vec::new(),
    };
    for (requests, snapshot) in [
        (&mut first, &first_snapshot),
        (&mut second, &second_snapshot),
    ] {
        requests.watch(Some(snapshot.cursor.epoch.clone()));
        let id = poll(requests, now, None);
        requests.receive(id, Poll::reply(snapshot).unwrap(), now);
        assert_eq!(requests.take_snapshot().as_ref(), Some(snapshot));
    }

    let first_poll = poll(&mut first, now, Some(&first_snapshot.cursor));
    let second_poll = poll(&mut second, now, Some(&second_snapshot.cursor));
    first.watch(None);
    assert_eq!(
        first.take_request(now, false),
        Some(Message::Cancel { id: first_poll }),
    );
    assert_eq!(first.take_request(now, true), None);
    assert_eq!(second.take_request(now, true), None);

    first_snapshot.cursor.revision += 1;
    first_snapshot
        .warnings
        .push(WorkspaceWarning::DocumentPersistenceBlocked {
            problem: PersistenceProblem::Io,
        });
    second_snapshot.cursor.revision += 1;
    second_snapshot
        .warnings
        .push(WorkspaceWarning::DocumentQuarantined);
    first.receive(first_poll, Poll::reply(&first_snapshot).unwrap(), now);
    second.receive(second_poll, Poll::reply(&second_snapshot).unwrap(), now);
    assert_eq!(first.take_snapshot(), None);
    assert_eq!(first.take_request(now, true), None);
    assert_eq!(second.take_snapshot(), Some(second_snapshot.clone()));
    assert!(poll(&mut second, now, Some(&second_snapshot.cursor)) > second_poll);

    first.watch(Some(first_snapshot.cursor.epoch.clone()));
    let reattached = poll(&mut first, now, None);
    assert!(reattached > first_poll);
    first.receive(first_poll, Poll::reply(&first_snapshot).unwrap(), now);
    assert_eq!(first.take_snapshot(), None);
    first.receive(reattached, Poll::reply(&first_snapshot).unwrap(), now);
    assert_eq!(first.take_snapshot(), Some(first_snapshot));
}
