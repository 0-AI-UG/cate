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
