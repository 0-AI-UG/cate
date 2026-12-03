use cate_protocol::{
    cli_rpc::{ApiAccess, ApiArea},
    external_api::COMMANDS,
};

#[test]
#[ignore = "gap: the external Browser API does not expose a locator command"]
fn browser_find_is_an_admitted_read_command() {
    let command = COMMANDS
        .iter()
        .find(|command| command.words == ["browser", "find"])
        .expect("browser find must be available to locate page elements by role and name");
    assert_eq!(command.area, ApiArea::Browser);
    assert_eq!(command.access, ApiAccess::Read);
}

#[test]
#[ignore = "gap: the external Browser API does not expose an observation command"]
fn browser_snapshot_is_an_admitted_read_command() {
    let command = COMMANDS
        .iter()
        .find(|command| command.words == ["browser", "snapshot"])
        .expect("browser snapshot must be available to observe page state");
    assert_eq!(command.area, ApiArea::Browser);
    assert_eq!(command.access, ApiAccess::Read);
}
