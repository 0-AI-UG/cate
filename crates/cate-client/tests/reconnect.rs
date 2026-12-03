use cate_client::{
    ConnectionAttempt, ConnectionFailure as Failure, ReconnectAction as Action,
    ReconnectController, ReconnectError, ReconnectState as State,
};
use std::time::Duration;
fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}
fn dial(controller: &mut ReconnectController, now: Duration) -> ConnectionAttempt {
    let Action::Dial(attempt) = controller.tick(now).unwrap() else {
        panic!("expected one dial: {:?}", controller.state());
    };
    assert_eq!(controller.tick(now).unwrap(), Action::None);
    attempt
}
#[test]
fn retry_budget_bounds_backoff_and_hint_storms_cannot_restart_exhausted_or_stopped_work() {
    let mut policy = ReconnectController::new();
    policy.start(ms(0)).unwrap();
    let mut now = ms(0);
    let mut attempt = dial(&mut policy, now);
    let first = attempt;
    for count in 1..=8 {
        assert!(
            policy
                .failed(
                    attempt,
                    now,
                    Failure::Unavailable,
                    if count % 2 == 0 { u16::MAX } else { 0 }
                )
                .unwrap()
        );
        assert_eq!(policy.failures(), count);
        if count < 8 {
            let State::Waiting { retry_at } = policy.state() else {
                panic!("missing backoff");
            };
            assert!((ms(200)..=ms(8000)).contains(&(retry_at - now)));
            assert_eq!(policy.tick(retry_at - ms(1)).unwrap(), Action::None);
            now = retry_at;
            let next = dial(&mut policy, now);
            assert_ne!(next, attempt);
            attempt = next;
        }
    }
    assert_eq!(policy.state(), State::Exhausted);
    assert_eq!(policy.tick(ms(59_000)).unwrap(), Action::None);
    assert!(!policy.wake(ms(59_000)).unwrap());
    assert!(policy.wake(ms(60_000)).unwrap());
    let next = dial(&mut policy, ms(60_000));
    assert_ne!(next, first);
    assert!(
        policy
            .failed(next, ms(60_000), Failure::Timeout, 0)
            .unwrap()
    );
    assert_eq!(policy.failures(), 1);
    assert!(!policy.wake(ms(60_100)).unwrap());
    policy.stop();
    assert!(!policy.wake(ms(200_000)).unwrap());
    assert_eq!(policy.tick(ms(300_000)).unwrap(), Action::None);
    assert_eq!(policy.state(), State::Stopped);
    policy.start(ms(300_000)).unwrap();
    assert_ne!(dial(&mut policy, ms(300_000)), next);
}
#[test]
fn handshakes_and_brief_live_periods_cannot_erase_flapping_failure_history() {
    let mut policy = ReconnectController::new();
    policy.start(ms(0)).unwrap();
    let first = dial(&mut policy, ms(0));
    assert!(
        !policy.ready(first, ms(0)).unwrap(),
        "handshake is not a validated document snapshot"
    );
    policy
        .failed(first, ms(0), Failure::Unavailable, 0)
        .unwrap();
    let second = dial(&mut policy, ms(200));
    assert!(policy.synchronizing(second));
    assert!(policy.ready(second, ms(300)).unwrap());
    assert_eq!(policy.failures(), 1);
    policy
        .failed(second, ms(1000), Failure::Timeout, 0)
        .unwrap();
    assert_eq!(policy.failures(), 2);
    let State::Waiting { retry_at } = policy.state() else {
        panic!("missing retry");
    };
    let third = dial(&mut policy, retry_at);
    policy.synchronizing(third);
    policy.ready(third, ms(2000)).unwrap();
    assert!(
        !policy.ready(third, ms(3000)).unwrap(),
        "duplicate readiness cannot extend stability time"
    );
    assert_eq!(policy.tick(ms(31_999)).unwrap(), Action::None);
    assert_eq!(policy.tick(ms(32_000)).unwrap(), Action::Stable);
    assert_eq!(policy.failures(), 0);
    assert_eq!(policy.tick(ms(33_000)).unwrap(), Action::None);
    policy
        .failed(third, ms(33_000), Failure::Timeout, 0)
        .unwrap();
    assert_eq!(policy.failures(), 1);
}
#[test]
fn retired_attempt_callbacks_cannot_reopen_a_stop_or_corrupt_the_current_clock() {
    let mut policy = ReconnectController::new();
    policy.start(ms(0)).unwrap();
    let retired = dial(&mut policy, ms(0));
    policy.start(ms(10)).unwrap();
    let current = dial(&mut policy, ms(10));
    assert!(!policy.synchronizing(retired));
    assert!(!policy.ready(retired, ms(0)).unwrap());
    assert!(
        !policy
            .failed(retired, ms(1_000_000), Failure::Storage, 0)
            .unwrap()
    );
    assert_eq!(policy.tick(ms(9)), Err(ReconnectError::ClockRegression));
    assert_eq!(policy.state(), State::Connecting { attempt: current });
    policy.synchronizing(current);
    policy.stop();
    assert!(!policy.ready(current, ms(20)).unwrap());
    assert!(!policy.failed(current, ms(20), Failure::Timeout, 0).unwrap());
    assert_eq!(policy.state(), State::Stopped);
}
#[test]
fn permanent_failures_require_explicit_user_retry_and_wake_hints_are_throttled() {
    for reason in [
        Failure::Denied,
        Failure::Incompatible,
        Failure::Protocol,
        Failure::Storage,
        Failure::Configuration,
        Failure::ResourceLimit,
    ] {
        let mut policy = ReconnectController::new();
        policy.start(ms(0)).unwrap();
        let attempt = dial(&mut policy, ms(0));
        policy.failed(attempt, ms(0), reason, 0).unwrap();
        assert_eq!(policy.state(), State::Blocked { reason });
        assert!(!policy.wake(ms(100_000)).unwrap());
        assert_eq!(policy.tick(ms(100_000)).unwrap(), Action::None);
        policy.start(ms(100_000)).unwrap();
        assert_ne!(dial(&mut policy, ms(100_000)), attempt);
    }
    let mut policy = ReconnectController::new();
    policy.start(ms(0)).unwrap();
    let first = dial(&mut policy, ms(0));
    policy
        .failed(first, ms(0), Failure::Timeout, u16::MAX)
        .unwrap();
    assert!(policy.wake(ms(100)).unwrap());
    let second = dial(&mut policy, ms(100));
    policy
        .failed(second, ms(100), Failure::Timeout, u16::MAX)
        .unwrap();
    assert!(!policy.wake(ms(200)).unwrap());
    assert_eq!(policy.failures(), 2);
    assert!(policy.wake(ms(5100)).unwrap());
    assert_eq!(policy.failures(), 2);
}
