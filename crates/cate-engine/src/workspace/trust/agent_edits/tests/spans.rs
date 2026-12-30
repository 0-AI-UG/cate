use super::*;
use cate_model::{EpochId, PanelId};

const ROOT: &str = "/repo";

fn span(panel: &str, call: &str) -> Span {
    Span {
        root: ROOT.into(),
        source: SessionId {
            epoch: EpochId::new("fixture-epoch").unwrap(),
            panel: PanelId::new(panel).unwrap(),
            generation: 1,
        },
        provider: AgentProvider::Codex,
        conversation: "session".into(),
        turn: None,
        call: Some(call.into()),
        tool: Some("Bash".into()),
        title: None,
        worktree: None,
    }
}

fn ends(spans: &mut Spans, call: &str) -> Time {
    assert!(spans.close(|span| span.call.as_deref() == Some(call)));
    spans.last
}

/// The calls that own a file, and whether they share it.
fn owners(spans: &mut Spans, started: Time, stamp: Option<Time>) -> Vec<(String, bool)> {
    let owners = spans.owners(Path::new(ROOT), started, &[stamp]);
    let [owners] = owners.as_slice() else {
        panic!("one file");
    };
    owners
        .iter()
        .map(|owner| (owner.span.call.clone().unwrap(), owner.ambiguous))
        .collect()
}

fn of(calls: &[&str], ambiguous: bool) -> Vec<(String, bool)> {
    calls
        .iter()
        .map(|call| ((*call).to_owned(), ambiguous))
        .collect()
}

/// Past the time in which stamps of files are not told apart.
fn settle(spans: &mut Spans) -> Time {
    std::thread::sleep(std::time::Duration::from_millis(15));
    spans.now()
}

#[test]
fn two_moments_are_never_the_same() {
    let mut spans = Spans::default();
    let times: Vec<_> = (0..1000).map(|_| spans.now()).collect();
    assert!(times.is_sorted_by(|one, other| one < other));
}

#[test]
fn a_file_belongs_to_the_call_that_ran_when_it_changed() {
    let mut spans = Spans::default();
    let started = spans.now();
    assert_eq!(owners(&mut spans, started, None), []);
    spans.open(span("one", "first"), None);
    // Written right after the call started.
    let early = spans.last + 1;
    settle(&mut spans);
    ends(&mut spans, "first");
    let between = settle(&mut spans);
    settle(&mut spans);
    spans.open(span("two", "second"), None);
    let late = settle(&mut spans);
    ends(&mut spans, "second");
    settle(&mut spans);
    let started = spans.now();
    let found = spans.owners(
        Path::new(ROOT),
        started,
        &[Some(early), Some(between), Some(late)],
    );
    let calls: Vec<Vec<_>> = found
        .iter()
        .map(|owners| owners.iter().map(|owner| owner.span.call.clone()).collect())
        .collect();
    assert_eq!(
        calls,
        [
            vec![Some("first".into())],
            vec![],
            vec![Some("second".into())]
        ]
    );
    assert_eq!(found[2][0].changed_at, late);
}

#[test]
fn agents_that_ran_at_once_both_get_a_file_and_it_says_so() {
    let mut spans = Spans::default();
    spans.open(span("one", "first"), None);
    spans.open(span("two", "second"), None);
    let written = settle(&mut spans);
    ends(&mut spans, "first");
    let started = spans.now();
    assert_eq!(
        owners(&mut spans, started, Some(written)),
        of(&["first", "second"], true)
    );
}

#[test]
fn of_one_agents_calls_the_latest_has_a_file() {
    let mut spans = Spans::default();
    spans.open(span("one", "task"), None);
    settle(&mut spans);
    spans.open(span("one", "inner"), None);
    let written = settle(&mut spans);
    ends(&mut spans, "inner");
    let started = spans.now();
    assert_eq!(
        owners(&mut spans, started, Some(written)),
        of(&["inner"], false)
    );
}

#[test]
fn a_file_without_a_stamp_changed_between_two_snapshots() {
    let mut spans = Spans::default();
    let first = settle(&mut spans);
    assert_eq!(owners(&mut spans, first, None), []);
    settle(&mut spans);
    spans.open(span("one", "move"), None);
    ends(&mut spans, "move");
    let started = settle(&mut spans);
    // Gone, or older than the last snapshot, which did not have it.
    let old = first - 3 * SECOND;
    let found = spans.owners(Path::new(ROOT), started, &[None, Some(old)]);
    assert!(found.iter().all(|owners| owners.len() == 1));
    // Another snapshot later the call is long over.
    let started = settle(&mut spans);
    assert_eq!(owners(&mut spans, started, None), []);
}

#[test]
fn a_repeated_start_opens_no_second_span_and_a_repeated_end_none_at_all() {
    let mut spans = Spans::default();
    spans.open(span("one", "call"), None);
    spans.open(span("one", "call"), None);
    assert_eq!(spans.spans.len(), 1);
    ends(&mut spans, "call");
    assert!(!spans.close(|_| true) && !spans.any_open());
}

#[test]
fn a_checkout_has_one_snapshot_at_a_time_and_one_more_for_all_asked_meanwhile() {
    let mut spans = Spans::default();
    let root = Path::new(ROOT);
    spans.ask(root);
    let [first] = spans.take().try_into().ok().unwrap();
    spans.ask(root);
    spans.ask(root);
    assert!(spans.take().is_empty());
    let wanted = spans.unmet();
    spans.met(&first);
    assert!(!spans.all_met(&wanted));
    let [second] = spans.take().try_into().ok().unwrap();
    // An agent that goes on does not keep the reader waiting.
    spans.ask(root);
    spans.met(&second);
    assert!(spans.all_met(&wanted));
    assert_eq!(spans.take().len(), 1);
}

#[test]
fn a_stamp_in_whole_seconds_still_finds_the_call_that_started_in_that_second() {
    let mut spans = Spans::default();
    let started = spans.now();
    spans.open(span("one", "call"), None);
    ends(&mut spans, "call");
    let second = spans.last - spans.last % SECOND;
    let found = owners(&mut spans, started, Some(second));
    assert_eq!(found, of(&["call"], false));
}
