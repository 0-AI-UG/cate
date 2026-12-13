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
fn an_unreachable_runtime_is_retried_without_end_at_a_bounded_rate() {
    let mut policy = ReconnectController::new();
    policy.start(ms(0)).unwrap();
    let mut now = ms(0);
    let mut seen = Vec::new();
    let mut delays = Vec::new();
    // Far more failures than a counter of a few bits could hold.
    for round in 0..600 {
        let attempt = dial(&mut policy, now);
        assert!(!seen.contains(&attempt));
        seen.push(attempt);
        let jitter = if round % 2 == 0 { u16::MAX } else { 0 };
        policy
            .failed(attempt, now, Failure::Unavailable, jitter)
            .unwrap();
        let State::Waiting { retry_at } = policy.state() else {
            panic!(
                "retrying ended after {round} failures: {:?}",
                policy.state()
            );
        };
        delays.push(retry_at - now);
        assert_eq!(policy.tick(retry_at - ms(1)).unwrap(), Action::None);
        now = retry_at;
    }
    assert!(delays[0] <= ms(300));
    assert!(
        delays[10..]
            .iter()
            .all(|delay| (ms(24_000)..=ms(30_000)).contains(delay))
    );
    policy.stop();
    assert!(!policy.wake(now + ms(60_000)).unwrap());
    assert_eq!(policy.tick(now + ms(90_000)).unwrap(), Action::None);
    assert_eq!(policy.state(), State::Stopped);
}
#[test]
fn a_wake_hint_dials_at_once_and_starts_the_backoff_over() {
    let mut policy = ReconnectController::new();
    policy.start(ms(0)).unwrap();
    let mut now = ms(0);
    for _ in 0..12 {
        let attempt = dial(&mut policy, now);
        policy.failed(attempt, now, Failure::Timeout, 0).unwrap();
        now = policy.next_wake().unwrap();
    }
    let attempt = dial(&mut policy, now);
    policy.failed(attempt, now, Failure::Timeout, 0).unwrap();
    now += ms(100);
    assert!(policy.wake(now).unwrap());
    let attempt = dial(&mut policy, now);
    policy.failed(attempt, now, Failure::Timeout, 0).unwrap();
    assert!(policy.next_wake().unwrap() - now <= ms(300));

    // A dial under way keeps its attempt; only what follows it is quick.
    for _ in 0..12 {
        now = policy.next_wake().unwrap();
        let attempt = dial(&mut policy, now);
        policy.failed(attempt, now, Failure::Timeout, 0).unwrap();
    }
    now = policy.next_wake().unwrap();
    let attempt = dial(&mut policy, now);
    assert!(!policy.wake(now).unwrap());
    assert_eq!(policy.current_attempt(), Some(attempt));
    policy.failed(attempt, now, Failure::Timeout, 0).unwrap();
    assert!(policy.next_wake().unwrap() - now <= ms(300));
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
    assert!(policy.wake(ms(5100)).unwrap());
}
