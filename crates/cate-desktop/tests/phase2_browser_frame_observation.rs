use cate_desktop::{BrowserFrameProbe, FrameDemand, ProbePull};
use cate_model::PanelId;
use cate_protocol::browser_host::{
    BootstrapStatus, PAGE_FRAME_HEADER_BYTES, PULL_PAGE_FRAME, PageFrameRequest, ProbeFrameStatus,
    RECORD_BYTES, RELEASE_PROBE_FRAME, bootstrap_reply,
};
use std::io;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

struct Host {
    requests: DuplexStream,
    replies: DuplexStream,
}

impl Host {
    async fn accept(&mut self) {
        let mut opening = [0; RECORD_BYTES];
        self.requests.read_exact(&mut opening).await.unwrap();
        self.replies
            .write_all(&bootstrap_reply(opening, BootstrapStatus::Accepted).unwrap())
            .await
            .unwrap();
    }

    async fn pull(&mut self, navigation: u64, size: (u16, u16), url: &str) {
        assert_eq!(self.requests.read_u8().await.unwrap(), PULL_PAGE_FRAME);
        let mut header = [0; PAGE_FRAME_HEADER_BYTES];
        self.requests.read_exact(&mut header).await.unwrap();
        let request = PageFrameRequest::decode(header).unwrap();
        assert_eq!(request.navigation, navigation);
        assert_eq!((request.width, request.height), size);
        let mut bytes = vec![0; usize::from(request.url_bytes)];
        self.requests.read_exact(&mut bytes).await.unwrap();
        assert_eq!(bytes, url.as_bytes());
    }

    async fn deliver(&mut self, sequence: u64, title: &str) {
        self.replies
            .write_u8(ProbeFrameStatus::DocumentTitle as u8)
            .await
            .unwrap();
        self.replies.write_u64(sequence).await.unwrap();
        self.replies
            .write_u16(title.len().try_into().unwrap())
            .await
            .unwrap();
        self.replies.write_all(title.as_bytes()).await.unwrap();
    }

    async fn release(&mut self, sequence: u64) {
        assert_eq!(self.requests.read_u8().await.unwrap(), RELEASE_PROBE_FRAME);
        assert_eq!(self.requests.read_u64().await.unwrap(), sequence);
        self.replies
            .write_u8(ProbeFrameStatus::Ok as u8)
            .await
            .unwrap();
    }
}

fn control_pipes() -> (DuplexStream, DuplexStream, Host) {
    let (writer, requests) = tokio::io::duplex(128);
    let (reader, replies) = tokio::io::duplex(128);
    (writer, reader, Host { requests, replies })
}

fn demand(navigation: u64, viewport: u64) -> FrameDemand {
    FrameDemand {
        attachment: 1,
        panel: PanelId::new("browser-observation-fixture").unwrap(),
        tab: 1,
        navigation,
        viewport,
        host: 1,
    }
}

#[tokio::test]
async fn a_page_snapshot_retries_the_same_demand_after_one_unavailable_frame() {
    let (writer, reader, mut host) = control_pipes();
    let url = "https://example.test/settled";
    let renderer = tokio::spawn(async move {
        host.accept().await;
        host.pull(7, (800, 600), url).await;
        host.replies
            .write_u8(ProbeFrameStatus::Unavailable as u8)
            .await
            .unwrap();
        host.pull(7, (800, 600), url).await;
        host.deliver(1, "Settled page").await;
        host.release(1).await;
    });
    let mut control = BrowserFrameProbe::connect(writer, reader).await.unwrap();
    let ProbePull::Frame(frame) = control
        .pull_page(&demand(7, 1), 800, 600, url)
        .await
        .unwrap()
    else {
        panic!("one unavailable response should retry the same page and use its fresh frame");
    };
    assert_eq!(frame.sequence(), 1);
    assert_eq!(frame.document_title(), Some("Settled page"));
    assert!(control.displayed().is_none());
    assert!(control.finish(frame, Some("fresh surface")).await.unwrap());
    assert_eq!(control.displayed(), Some(&"fresh surface"));
    renderer.await.unwrap();
}

#[tokio::test]
async fn an_old_document_surface_is_released_without_display_after_navigation_and_resize() {
    let (writer, reader, mut host) = control_pipes();
    let first = "https://example.test/first";
    let second = "https://example.test/second";
    let renderer = tokio::spawn(async move {
        host.accept().await;
        host.pull(1, (800, 600), first).await;
        host.deliver(1, "First page").await;
        host.release(1).await;
        host.pull(2, (600, 800), second).await;
        host.deliver(2, "Second page").await;
        host.release(2).await;
    });
    let mut control = BrowserFrameProbe::connect(writer, reader).await.unwrap();
    let old = demand(1, 1);
    let new = demand(2, 2);
    let ProbePull::Frame(frame) = control.pull_page(&old, 800, 600, first).await.unwrap() else {
        panic!("first frame expected");
    };
    assert_eq!(frame.document_title(), Some("First page"));
    assert!(matches!(
        control.pull_page(&new, 600, 800, second).await.unwrap(),
        ProbePull::Busy
    ));
    assert!(!control.finish(frame, Some("old surface")).await.unwrap());
    assert!(control.displayed().is_none());

    let ProbePull::Frame(frame) = control.pull_page(&new, 600, 800, second).await.unwrap() else {
        panic!("replacement frame expected after draining the old import");
    };
    assert_eq!(frame.sequence(), 2);
    assert_eq!(frame.document_title(), Some("Second page"));
    assert!(control.finish(frame, Some("new surface")).await.unwrap());
    assert_eq!(control.displayed(), Some(&"new surface"));
    renderer.await.unwrap();
}

#[tokio::test]
async fn neither_frame_is_displayed_when_the_retry_also_becomes_obsolete() {
    let (writer, reader, mut host) = control_pipes();
    let stages = [
        (1, (800, 600), "https://example.test/first"),
        (2, (600, 800), "https://example.test/retry"),
        (3, (900, 600), "https://example.test/current"),
    ];
    let renderer = tokio::spawn(async move {
        host.accept().await;
        for (navigation, dimensions, url) in &stages[..2] {
            host.pull(*navigation, *dimensions, url).await;
            host.deliver(*navigation, url).await;
            host.release(*navigation).await;
        }
    });
    let mut control = BrowserFrameProbe::connect(writer, reader).await.unwrap();
    for index in 0..2 {
        let (navigation, (width, height), url) = stages[index];
        let ProbePull::Frame(frame) = control
            .pull_page(&demand(navigation, navigation), width, height, url)
            .await
            .unwrap()
        else {
            panic!("each capture should first offer its own matching native frame");
        };
        assert_eq!(frame.sequence(), navigation);
        assert_eq!(frame.document_title(), Some(url));
        let (next, (width, height), url) = stages[index + 1];
        assert!(matches!(
            control
                .pull_page(&demand(next, next), width, height, url)
                .await
                .unwrap(),
            ProbePull::Busy
        ));
        assert!(!control.finish(frame, Some(navigation)).await.unwrap());
        assert!(control.displayed().is_none());
    }
    renderer.await.unwrap();
}

#[tokio::test]
async fn twelve_alternating_page_generations_display_only_the_current_native_viewport() {
    let (writer, reader, mut host) = control_pipes();
    let stages: Vec<_> = (1..=12_u64)
        .map(|navigation| {
            let url = format!("https://example.test/generation-{navigation}");
            let title = format!("Swatch generation {}", navigation - 1);
            let fresh = if navigation % 2 == 1 {
                (800, 600)
            } else {
                (1000, 750)
            };
            let stale = if navigation % 2 == 1 {
                (1000, 750)
            } else {
                (800, 600)
            };
            (navigation, url, title, stale, fresh)
        })
        .collect();
    let fixture = stages.clone();
    let renderer = tokio::spawn(async move {
        host.accept().await;
        for (navigation, url, title, stale, fresh) in fixture {
            let sequence = navigation * 2 - 1;
            host.pull(navigation, stale, &url).await;
            host.deliver(sequence, &title).await;
            host.release(sequence).await;
            host.pull(navigation, fresh, &url).await;
            host.deliver(sequence + 1, &title).await;
            host.release(sequence + 1).await;
        }
    });
    let mut control = BrowserFrameProbe::connect(writer, reader).await.unwrap();
    for (navigation, url, title, stale, fresh) in stages {
        let retired = demand(navigation, navigation * 2 - 1);
        let current = demand(navigation, navigation * 2);
        let ProbePull::Frame(previous) = control
            .pull_page(&retired, stale.0, stale.1, &url)
            .await
            .unwrap()
        else {
            panic!("previous viewport must offer its exact frame");
        };
        assert_eq!(previous.sequence(), navigation * 2 - 1);
        assert!(matches!(
            control
                .pull_page(&current, fresh.0, fresh.1, &url)
                .await
                .unwrap(),
            ProbePull::Busy
        ));
        assert!(
            !control
                .finish(previous, Some((navigation, stale)))
                .await
                .unwrap()
        );
        assert!(control.displayed().is_none());

        let ProbePull::Frame(frame) = control
            .pull_page(&current, fresh.0, fresh.1, &url)
            .await
            .unwrap()
        else {
            panic!("the current viewport must offer a new frame");
        };
        assert_eq!(frame.sequence(), navigation * 2);
        assert_eq!(frame.document_title(), Some(title.as_str()));
        assert!(
            control
                .finish(frame, Some((navigation, fresh)))
                .await
                .unwrap()
        );
        assert_eq!(control.displayed(), Some(&(navigation, fresh)));
    }
    renderer.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_partial_native_frame_reply_closes_its_control_at_the_frame_deadline() {
    let (writer, reader, mut host) = control_pipes();
    let url = "https://example.test/silent";
    let renderer = tokio::spawn(async move {
        host.accept().await;
        host.pull(1, (800, 600), url).await;
        host.replies
            .write_u8(ProbeFrameStatus::DocumentTitle as u8)
            .await
            .unwrap();
        assert_eq!(host.requests.read(&mut [0]).await.unwrap(), 0);
    });
    let mut control = BrowserFrameProbe::<_, _, ()>::connect(writer, reader)
        .await
        .unwrap();
    let start = tokio::time::Instant::now();
    assert!(matches!(
        control.pull_page(&demand(1, 1), 800, 600, url).await,
        Err(error) if error.kind() == io::ErrorKind::TimedOut
    ));
    assert_eq!(start.elapsed(), std::time::Duration::from_secs(35));
    assert!(control.displayed().is_none());
    assert!(matches!(
        control.pull_page(&demand(1, 1), 800, 600, url).await,
        Err(error) if error.kind() == io::ErrorKind::NotConnected
    ));
    renderer.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_replacement_host_loads_the_requested_navigation_after_the_old_wire_times_out() {
    let (writer, reader, mut stale_host) = control_pipes();
    let first = "http://127.0.0.1:4173/old";
    let next = "http://127.0.0.1:4173/replacement";
    let stale = tokio::spawn(async move {
        stale_host.accept().await;
        stale_host.pull(1, (640, 480), first).await;
        stale_host
            .replies
            .write_u8(ProbeFrameStatus::DocumentTitle as u8)
            .await
            .unwrap();
        assert_eq!(
            stale_host.requests.read_u8().await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    });
    let mut abandoned = BrowserFrameProbe::<_, _, ()>::connect(writer, reader)
        .await
        .unwrap();
    let initial = demand(1, 1);
    assert!(matches!(
        abandoned.pull_page(&initial, 640, 480, first).await,
        Err(error) if error.kind() == io::ErrorKind::TimedOut
    ));
    let replacement = FrameDemand {
        attachment: 2,
        navigation: 2,
        host: 2,
        ..initial
    };
    assert!(matches!(
        abandoned.pull_page(&replacement, 640, 480, next).await,
        Err(error) if error.kind() == io::ErrorKind::NotConnected
    ));
    assert!(abandoned.displayed().is_none());
    stale.await.unwrap();

    let (writer, reader, mut new_host) = control_pipes();
    let fresh = tokio::spawn(async move {
        new_host.accept().await;
        new_host.pull(2, (640, 480), next).await;
        new_host.deliver(1, "Replacement workspace page").await;
        new_host.release(1).await;
    });
    let mut control = BrowserFrameProbe::connect(writer, reader).await.unwrap();
    let ProbePull::Frame(frame) = control
        .pull_page(&replacement, 640, 480, next)
        .await
        .unwrap()
    else {
        panic!("the fresh Browser control did not return its first frame")
    };
    assert!(frame.document_loaded());
    assert_eq!(frame.document_title(), Some("Replacement workspace page"));
    assert!(
        control
            .finish(frame, Some("replacement surface"))
            .await
            .unwrap()
    );
    assert_eq!(control.displayed(), Some(&"replacement surface"));
    fresh.await.unwrap();
}

#[tokio::test]
async fn frame_receipts_are_released_after_display_and_failed_import_on_the_same_page() {
    let (writer, reader, mut host) = control_pipes();
    let url = "http://localhost:9000/private-frame";
    let renderer = tokio::spawn(async move {
        host.accept().await;
        for sequence in 1..=3 {
            host.pull(7, (800, 600), url).await;
            host.deliver(sequence, "Same page").await;
            host.release(sequence).await;
        }
    });
    let mut control = BrowserFrameProbe::connect(writer, reader).await.unwrap();
    let page = demand(7, 1);
    for (sequence, surface, displayed) in [
        (1, Some("original surface"), Some("original surface")),
        (2, None, Some("original surface")),
        (3, Some("replacement surface"), Some("replacement surface")),
    ] {
        let ProbePull::Frame(frame) = control.pull_page(&page, 800, 600, url).await.unwrap() else {
            panic!("expected a fresh receipt for the same navigation after release");
        };
        assert_eq!(frame.sequence(), sequence);
        assert_eq!(frame.document_title(), Some("Same page"));
        assert_eq!(
            control.finish(frame, surface).await.unwrap(),
            surface.is_some()
        );
        assert_eq!(control.displayed().copied(), displayed);
    }
    renderer.await.unwrap();
}
