use super::run;

#[tokio::test]
#[ignore = "gap: signed-probe-takes-the-focus"]
async fn the_resumed_canvas_handles_the_queued_wheel_with_and_without_terminal_output() {
    let result = run("runtime-backlog", 3).await;
    let samples = result["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    for (sample, delta) in samples.iter().zip([-24, 24]) {
        assert_eq!(sample["inputCount"], 1);
        assert_eq!(sample["deltaY"], delta);
        assert!(sample["desktopFrozenMs"].as_f64().unwrap() >= 3000.0);
    }
    assert_eq!(samples[0]["outputStreamsStartedWhileFrozen"], 0);
    assert_eq!(samples[1]["outputStreamsStartedWhileFrozen"], 3);
}
