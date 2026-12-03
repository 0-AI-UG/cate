use super::*;
use reqwest::{StatusCode, header::CONTENT_TYPE, redirect::Policy};

async fn request(
    turn: &Turn,
    body: Value,
    credential: Option<&str>,
) -> (StatusCode, String, String) {
    let fixture = ResponsesFixture::bind().await.unwrap();
    let address = fixture.address();
    assert!(address.ip().is_loopback());
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(DEADLINE)
        .build()
        .unwrap();
    let mut request = client
        .post(format!("http://{address}/v1/responses"))
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_string());
    if let Some(credential) = credential {
        request = request.bearer_auth(credential);
    }
    let exchange = async {
        let response = request.send().await.unwrap();
        let status = response.status();
        let mime = response.headers()[CONTENT_TYPE]
            .to_str()
            .unwrap()
            .to_owned();
        (status, mime, response.text().await.unwrap())
    };
    let (server, result) = tokio::join!(fixture.serve_once(turn), exchange);
    assert_eq!(server.unwrap(), result.0 == StatusCode::OK);
    result
}

#[tokio::test]
async fn codex_responses_fixture_streams_a_single_completed_turn() {
    let (status, mime, body) = request(&FIRST_TURN, json!({
        "model": MODEL, "stream": true,
        "input": [
            {"role": "developer", "content": [{"type": "input_text", "text": "fixture instructions"}]},
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": FIRST_TURN.prompt}]},
        ],
    }), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mime, "text/event-stream");
    let events: Vec<Value> = body
        .strip_suffix("\n\n")
        .unwrap()
        .split("\n\n")
        .enumerate()
        .map(|(sequence, event)| {
            let (name, data) = event.split_once("\ndata: ").unwrap();
            let data: Value = serde_json::from_str(data).unwrap();
            assert_eq!(data["type"], name.strip_prefix("event: ").unwrap());
            assert_eq!(data["sequence_number"], sequence);
            data
        })
        .collect();
    let kinds: Vec<_> = events
        .iter()
        .map(|event| event["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "response.created",
            "response.in_progress",
            "response.output_item.added",
            "response.content_part.added",
            "response.output_text.delta",
            "response.output_text.delta",
            "response.output_text.done",
            "response.content_part.done",
            "response.output_item.done",
            "response.completed",
        ]
    );
    assert_eq!(events[0]["response"]["id"], FIRST_TURN.response_id);
    assert_eq!(events[0]["response"]["status"], "in_progress");
    let deltas: String = events[4..=5]
        .iter()
        .map(|event| {
            assert_eq!(event["item_id"], FIRST_TURN.item_id);
            assert_eq!(event["output_index"], 0);
            assert_eq!(event["content_index"], 0);
            event["delta"].as_str().unwrap()
        })
        .collect();
    assert_eq!(deltas, FIRST_TURN.reply);
    let complete = &events.last().unwrap()["response"];
    assert_eq!(complete["id"], FIRST_TURN.response_id);
    assert_eq!(complete["status"], "completed");
    assert_eq!(complete["output"][0], events[8]["item"]);
    assert_eq!(
        complete["output"][0]["content"][0]["text"],
        FIRST_TURN.reply
    );
    assert_eq!(complete["usage"]["total_tokens"], 11);
}

#[tokio::test]
async fn codex_responses_fixture_rejects_credentials_and_out_of_scope_requests() {
    for (body, credential) in [
        (
            json!({"model": MODEL, "stream": true, "input": FIRST_TURN.prompt}),
            Some("fixture-token"),
        ),
        (
            json!({"model": "another-model", "stream": true, "input": FIRST_TURN.prompt}),
            None,
        ),
        (
            json!({"model": MODEL, "stream": false, "input": FIRST_TURN.prompt}),
            None,
        ),
        (
            json!({"model": MODEL, "stream": true, "input": "unrecognized prompt"}),
            None,
        ),
        (
            json!({"model": MODEL, "stream": true, "input": FIRST_TURN.prompt,
                "previous_response_id": FIRST_TURN.response_id}),
            None,
        ),
    ] {
        let (status, mime, response) = request(&FIRST_TURN, body, credential).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(mime, "application/json");
        assert!(!response.contains("fixture-token"));
        let response: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(response["error"]["type"], "invalid_request_error");
    }
}

#[tokio::test]
async fn codex_responses_fixture_requires_local_history_for_resume() {
    let user = |prompt| json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": prompt}]});
    let first = user(FIRST_TURN.prompt);
    let reply = json!({"type": "message", "role": "assistant", "content": [
        {"type": "output_text", "text": FIRST_TURN.reply}
    ]});
    let resumed = user(RESUMED_TURN.prompt);
    let body = |history| json!({"model": MODEL, "stream": true, "input": history});

    for missing_or_unordered in [
        vec![resumed.clone()],
        vec![first.clone(), resumed.clone()],
        vec![reply.clone(), first.clone(), resumed.clone()],
        vec![first.clone(), reply.clone()],
    ] {
        let (status, _, _) = request(&RESUMED_TURN, body(missing_or_unordered), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, mime, events) =
        request(&RESUMED_TURN, body(vec![first, reply, resumed]), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mime, "text/event-stream");
    let complete: Value = serde_json::from_str(
        events
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(complete["response"]["id"], RESUMED_TURN.response_id);
    let message = &complete["response"]["output"][0];
    assert_eq!(message["id"], RESUMED_TURN.item_id);
    assert_eq!(message["content"][0]["text"], RESUMED_TURN.reply);
}
