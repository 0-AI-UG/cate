use super::{Request, finish_folder_pick};
use tokio::sync::oneshot;

#[tokio::test]
async fn cancelling_the_native_folder_picker_leaves_it_available_and_a_pick_opens_that_folder() {
    let mut picker_open = true;
    let mut input_error = None;
    let (respond, pending) = oneshot::channel();
    respond.send(Ok(None)).unwrap();
    let request = finish_folder_pick(
        &mut picker_open,
        &mut input_error,
        pending.await.unwrap_or(Ok(None)),
    );
    assert!(request.is_none());
    assert!(!picker_open);
    assert!(input_error.is_none());

    let fixture = cate_test_support::TestRun::new().unwrap();
    let folder = fixture.root().join("project");
    std::fs::create_dir(&folder).unwrap();
    picker_open = true;
    let (respond, pending) = oneshot::channel();
    respond.send(Ok(Some(vec![folder.clone()]))).unwrap();
    let request = finish_folder_pick(
        &mut picker_open,
        &mut input_error,
        pending.await.unwrap_or(Ok(None)),
    );
    assert!(matches!(request, Some(Request::Open(path)) if path == folder));
    assert!(!picker_open);
    assert!(input_error.is_none());
}
