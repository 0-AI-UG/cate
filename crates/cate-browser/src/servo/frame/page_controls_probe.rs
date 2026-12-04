use super::{
    DEADLINE, LoopbackRenderer, evaluate_script, loopback_page, matches_loopback_colors, start_page,
};
use serde_json::{Value, json};
use servo::RenderingContext;
use std::{path::PathBuf, time::Instant};

fn evaluate(renderer: &LoopbackRenderer, script: &str) -> Value {
    let json = evaluate_script(renderer, script)
        .unwrap_or_else(|status| panic!("{script} failed with {status:?}"));
    serde_json::from_str(&json).unwrap()
}

#[test]
#[ignore = "requires an explicit private candidate profile"]
fn page_zoom_relayouts_and_scripts_return_json_from_the_rendered_document() {
    let profile = PathBuf::from(std::env::var_os("CATE_SERVO_CONTROLS_PROBE_PROFILE").unwrap());
    assert!(profile.is_absolute() && profile.read_dir().unwrap().next().is_none());
    let deadline = Instant::now() + DEADLINE;
    let (page, url) = start_page(deadline, false).unwrap();
    let mut renderer = LoopbackRenderer::new(&profile, url.clone());
    renderer
        .render(page, &url, deadline, |rendering, _| {
            Ok(matches_loopback_colors(rendering, false))
        })
        .unwrap();

    assert_eq!(
        evaluate(&renderer, "document.title"),
        json!(loopback_page::TITLE)
    );
    assert_eq!(
        evaluate(
            &renderer,
            "({list: [1, true, null, undefined], text: 'x', node: document.body})"
        ),
        json!({"list": [1.0, true, null, null], "text": "x", "node": null})
    );
    assert_eq!(
        evaluate(&renderer, "[innerWidth, devicePixelRatio]"),
        json!([64.0, 1.0])
    );
    assert!(evaluate_script(&renderer, "throw new Error('page')").is_err());

    // Page zoom changes the CSS viewport, not the 64 device-pixel frame.
    renderer.view.set_page_zoom(2.0);
    let zoomed = loop {
        let observed = evaluate(&renderer, "[innerWidth, devicePixelRatio]");
        if observed == json!([32.0, 2.0]) || Instant::now() > deadline {
            break observed;
        }
        renderer.servo.spin_event_loop();
    };
    assert_eq!(zoomed, json!([32.0, 2.0]));
    assert_eq!(renderer.rendering.size().width, 64);
}
