use super::*;
use cate_protocol::browser_host::{OPEN_PAGE_SLOT, RETIRE_PAGE_SLOT, SELECT_PAGE_SLOT};
use std::net::Ipv4Addr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, duplex, split},
    time::advance,
};

#[tokio::test(start_paused = true)]
#[ignore = "gap: browser-idle-manual-slot-expiry"]
async fn returning_to_an_idle_manual_page_reopens_it_after_eleven_minutes() {
    let (client, host) = duplex(64);
    let (reader, writer) = split(client);
    let mut control = BrowserControl::accepted(Box::new(writer), Box::new(reader));
    let (mut reader, mut writer) = split(host);
    let host = async {
        let mut last_id = 0;
        let mut retired = Vec::new();
        loop {
            let opcode = match reader.read_u8().await {
                Ok(opcode) => opcode,
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(error) => panic!("fixture Browser host failed: {error}"),
            };
            match opcode {
                OPEN_PAGE_SLOT => {
                    last_id += 1;
                    writer.write_u8(0).await.unwrap();
                    writer.write_u64(last_id).await.unwrap();
                }
                SELECT_PAGE_SLOT => {
                    let id = reader.read_u64().await.unwrap();
                    assert!(id <= last_id && !retired.contains(&id));
                    writer.write_u8(0).await.unwrap();
                }
                RETIRE_PAGE_SLOT => {
                    retired.push(reader.read_u64().await.unwrap());
                    writer.write_u8(0).await.unwrap();
                }
                unexpected => panic!("unexpected Browser host operation {unexpected}"),
            }
        }
        retired
    };

    let connector = PageConnector::bind((Ipv4Addr::LOCALHOST, 0).into(), [19; 32])
        .await
        .unwrap();
    let launch = connector.page_launch();
    let desktop = async {
        let manual = FrameDemand {
            attachment: 1,
            panel: PanelId::new("memory-manual").unwrap(),
            tab: 1,
            navigation: 1,
            viewport: 1,
            host: 1,
        };
        let active = FrameDemand {
            panel: PanelId::new("memory-active").unwrap(),
            ..manual.clone()
        };
        let mut retained = RetainedPages::default();
        for demand in [&manual, &active] {
            let SlotRoute::Selected(Some(id)) = retained
                .select(&mut control, &launch, demand, false)
                .await
                .unwrap()
            else {
                panic!("could not seed the Browser page");
            };
            let page = retained.by_id_mut(id);
            page.displayed = true;
            page.navigation = Some((demand.clone(), 1));
        }
        let manual_id = retained.matching(&launch, &manual).unwrap().id;
        let active_id = retained.matching(&launch, &active).unwrap().id;
        advance(Duration::from_secs(10 * 60)).await;
        assert_eq!(
            retained
                .select(&mut control, &launch, &active, false)
                .await
                .unwrap(),
            SlotRoute::Selected(Some(active_id))
        );
        advance(Duration::from_secs(60)).await;
        let reopened = retained
            .select(&mut control, &launch, &manual, false)
            .await
            .unwrap();
        assert_eq!(retained.matching(&launch, &active).unwrap().id, active_id);
        drop(control);
        (manual_id, reopened)
    };

    let (retired, (manual_id, reopened)) = tokio::join!(host, desktop);
    assert_ne!(
        reopened,
        SlotRoute::Selected(Some(manual_id)),
        "returning to the manual page after eleven idle minutes still selects its original live slot"
    );
    assert_eq!(retired, [manual_id.get()]);
}

#[tokio::test]
#[ignore = "gap: browser-history-slot-retention"]
async fn slot_capacity_does_not_evict_a_page_with_observed_back_forward_history() {
    use cate_protocol::browser_host::{GET_PAGE_HISTORY, ProbeFrameStatus};
    use std::collections::BTreeSet;

    let (client, host) = duplex(128);
    let (reader, writer) = split(client);
    let mut control = BrowserControl::accepted(Box::new(writer), Box::new(reader));
    let (mut reader, mut writer) = split(host);
    let host = async {
        let mut last_id = 0;
        let mut selected = 0;
        let mut live = BTreeSet::new();
        let mut retired = Vec::new();
        loop {
            match reader.read_u8().await {
                Ok(OPEN_PAGE_SLOT) if live.len() == 2 => {
                    writer
                        .write_u8(ProbeFrameStatus::Unavailable as u8)
                        .await
                        .unwrap();
                }
                Ok(OPEN_PAGE_SLOT) => {
                    last_id += 1;
                    live.insert(last_id);
                    writer.write_u8(0).await.unwrap();
                    writer.write_u64(last_id).await.unwrap();
                }
                Ok(SELECT_PAGE_SLOT) => {
                    selected = reader.read_u64().await.unwrap();
                    assert!(live.contains(&selected));
                    writer.write_u8(0).await.unwrap();
                }
                Ok(GET_PAGE_HISTORY) => {
                    assert_eq!(reader.read_u64().await.unwrap(), selected);
                    let history = PageHistoryState {
                        back: selected == 1,
                        forward: selected == 1,
                    };
                    writer.write_u8(0).await.unwrap();
                    writer.write_u8(history.encode()).await.unwrap();
                }
                Ok(RETIRE_PAGE_SLOT) => {
                    let id = reader.read_u64().await.unwrap();
                    assert!(live.remove(&id));
                    retired.push(id);
                    writer.write_u8(0).await.unwrap();
                }
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
                unexpected => panic!("unexpected Browser host operation {unexpected:?}"),
            }
        }
        retired
    };
    let connector = PageConnector::bind((Ipv4Addr::LOCALHOST, 0).into(), [62; 32])
        .await
        .unwrap();
    let launch = connector.page_launch();
    let desktop = async {
        let history = FrameDemand {
            attachment: 1,
            panel: PanelId::new("history-browser").unwrap(),
            tab: 1,
            navigation: 1,
            viewport: 1,
            host: 1,
        };
        let clean = FrameDemand {
            tab: 2,
            ..history.clone()
        };
        let next = FrameDemand {
            tab: 3,
            ..history.clone()
        };
        let mut retained = RetainedPages::default();
        for (generation, demand) in [(1, &history), (2, &clean)] {
            let SlotRoute::Selected(Some(id)) = retained
                .select(&mut control, &launch, demand, false)
                .await
                .unwrap()
            else {
                panic!("fixture could not open selected page");
            };
            let observed = control.page_history(generation).await.unwrap().unwrap();
            assert_eq!(observed.back, demand == &history);
            assert_eq!(observed.forward, demand == &history);
            let page = retained.by_id_mut(id);
            page.displayed = true;
            page.navigation = Some((demand.clone(), generation));
            page.history_observed = Some((demand.clone(), observed));
        }
        let asked = retained
            .select(&mut control, &launch, &next, false)
            .await
            .unwrap();
        let kept = retained
            .matching(&launch, &history)
            .map(|page| page.id.get());
        drop(control);
        (asked, kept)
    };
    let (retired, (asked, kept)) = tokio::join!(host, desktop);
    assert!(matches!(
        asked,
        SlotRoute::Selected(Some(_)) | SlotRoute::Rejected(PageScrollOutcome::Busy)
    ));
    assert_eq!(
        kept,
        Some(1),
        "page with observed back and forward history was reclaimed at capacity, retired slots: {retired:?}"
    );
    assert!(!retired.contains(&1));
}
