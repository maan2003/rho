use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use super::{
    FakeModel, FakeModelConfig, OpenAiRequest, Scenario, TerminalOutcome, newest_topic,
    synthetic_result_bytes,
};

#[tokio::test]
async fn openai_websocket_is_deterministic_and_continues_after_tool_result() {
    let server = FakeModel::start(FakeModelConfig::seeded(7)).await.unwrap();
    let url = server.openai_base_url().replace("http://", "ws://") + "/codex/responses";
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    socket
        .send(Message::Text(
            json!({
                "type":"response.create","model":"gpt-test","input":[],
                "tools":[{"type":"custom","name":"exec"}]
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let first = read_turn(&mut socket).await;
    assert!(
        !first
            .iter()
            .any(|event| event["type"] == "codex.rate_limits")
    );
    assert!(
        first
            .iter()
            .any(|event| event["type"] == "response.custom_tool_call_input.delta")
    );
    socket.send(Message::Text(json!({
        "type":"response.create","model":"gpt-test",
        "input":[{"type":"custom_tool_call_output","call_id":"call_fake_0","output":"done"}],
        "tools":[{"type":"custom","name":"exec"}]
    }).to_string().into())).await.unwrap();
    let second = read_turn(&mut socket).await;
    assert!(second.iter().any(|event| matches!(
        event["type"].as_str(),
        Some("response.output_text.delta" | "response.custom_tool_call_input.delta")
    )));
    assert_eq!(server.metrics().completed_turns, 2);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn responses_websocket_can_report_distinct_session_and_weekly_allowances() {
    let mut config = FakeModelConfig::seeded(7);
    config.report_allowance = true;
    let server = FakeModel::start(config).await.unwrap();
    let url = server.openai_base_url().replace("http://", "ws://") + "/codex/responses";
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    socket
        .send(Message::Text(
            json!({"type":"response.create","model":"gpt-test","input":[]})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let turn = read_turn(&mut socket).await;
    let event = turn
        .iter()
        .find(|event| event["type"] == "codex.rate_limits")
        .unwrap();
    let limits = &event["rate_limits"];
    assert_eq!(limits["primary"]["window_minutes"], 300);
    assert_eq!(limits["primary"]["used_percent"], 61);
    assert_eq!(limits["secondary"]["window_minutes"], 10_080);
    assert_eq!(limits["secondary"]["used_percent"], 34);
    assert!(
        limits["secondary"]["reset_at"].as_i64().unwrap()
            > limits["primary"]["reset_at"].as_i64().unwrap()
    );
    assert_eq!(turn.last().unwrap()["type"], "response.completed");
    server.shutdown().await.unwrap();
}

async fn read_turn(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Vec<Value> {
    let mut events = Vec::new();
    loop {
        let message = socket.next().await.unwrap().unwrap().into_text().unwrap();
        let event: Value = serde_json::from_str(&message).unwrap();
        let done = event["type"] == "response.completed" || event["type"] == "response.failed";
        events.push(event);
        if done {
            return events;
        }
    }
}

#[tokio::test]
async fn anthropic_stream_has_native_sse_events_and_real_error_body() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let server = FakeModel::start(FakeModelConfig::seeded(11)).await.unwrap();
    let client = reqwest::Client::new();
    let response = client
        .post(format!("{}/v1/messages", server.anthropic_base_url()))
        .json(&json!({
            "model":"claude-test","messages":[{"role":"user","content":"hello"}],"stream":true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body = response.text().await.unwrap();
    assert!(body.contains("event: message_start"));
    assert!(body.contains("event: message_stop"));

    let mut config = FakeModelConfig::seeded(11);
    config.distribution.forced_outcome = Some(TerminalOutcome::RateLimit);
    let limited = FakeModel::start(config).await.unwrap();
    let response = client
        .post(format!("{}/v1/messages", limited.anthropic_base_url()))
        .json(&json!({
            "model":"claude-test","messages":[],"stream":true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["type"],
        "rate_limit_error"
    );
    server.shutdown().await.unwrap();
    limited.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_scripted_reply_is_the_words_of_the_answer_on_both_providers() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let reply = "## Heading\n\nFirst paragraph.\n\nSecond paragraph.";
    let mut config = FakeModelConfig::seeded(11);
    config.scenario = Scenario::ClarifyingQuestion;
    config.reply = Some(reply.to_owned());
    let server = FakeModel::start(config).await.unwrap();
    let client = reqwest::Client::new();
    let body = client
        .post(format!("{}/v1/messages", server.anthropic_base_url()))
        .json(&json!({
            "model":"claude-test","stream":true,
            "messages":[{"role":"user","content":"hello"}],
            "tools":[{"name":"exec","input_schema":{"type":"object"}}]
        }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let said = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(|data| serde_json::from_str::<Value>(data).unwrap())
        .filter_map(|event| event["delta"]["text"].as_str().map(str::to_owned))
        .collect::<String>();
    assert_eq!(said, reply);

    let events = openai_events(
        &client,
        &server,
        json!({"model":"gpt-test","tools":[{"type":"custom","name":"exec"}],"input":[{"role":"user","content":"[#57 tide@lab] Plot it"}]}),
    )
    .await;
    let code = events
        .iter()
        .find_map(|event| {
            (event["type"] == "response.output_item.done"
                && event["item"]["type"] == "custom_tool_call")
                .then(|| event["item"]["input"].as_str())
                .flatten()
        })
        .unwrap();
    assert!(
        code.starts_with(&format!("chat.send({reply:?}, \"message\", thread=57)")),
        "{code}"
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn rate_limit_scenario_uses_provider_http_errors_and_retry_after() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let client = reqwest::Client::new();
    let mut config = FakeModelConfig::seeded(4);
    config.scenario = Scenario::RateLimit;
    let server = FakeModel::start(config).await.unwrap();

    let openai = client
        .post(format!("{}/codex/responses", server.openai_base_url()))
        .json(&json!({"model":"gpt-test","input":[],"tools":[]}))
        .send()
        .await
        .unwrap();
    assert_eq!(openai.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(openai.headers()["retry-after"], "1");
    assert_eq!(
        openai.json::<Value>().await.unwrap()["error"]["type"],
        "rate_limit_error"
    );

    let overloaded = client
        .post(format!("{}/v1/messages", server.anthropic_base_url()))
        .json(&json!({"model":"claude-test","messages":[],"stream":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(overloaded.status().as_u16(), 529);
    assert_eq!(overloaded.headers()["retry-after"], "1");
    assert_eq!(
        overloaded.json::<Value>().await.unwrap()["error"]["type"],
        "overloaded_error"
    );

    let retry = openai_events(&client, &server, json!({"model":"gpt-test"})).await;
    assert!(
        retry
            .iter()
            .any(|event| event["type"] == "response.completed")
    );
    server.shutdown().await.unwrap();

    let mut config = FakeModelConfig::seeded(4);
    config.scenario = Scenario::RateLimit;
    let anthropic_server = FakeModel::start(config).await.unwrap();
    let limited = client
        .post(format!(
            "{}/v1/messages",
            anthropic_server.anthropic_base_url()
        ))
        .json(&json!({"model":"claude-test","messages":[],"stream":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.headers()["retry-after"], "1");
    assert_eq!(
        limited.json::<Value>().await.unwrap()["error"]["type"],
        "rate_limit_error"
    );
    anthropic_server.shutdown().await.unwrap();
}

#[tokio::test]
async fn stream_cut_before_python_admission_allows_retry() {
    let mut config = FakeModelConfig::seeded(8);
    config.scenario = Scenario::StreamCut;
    let server = FakeModel::start(config).await.unwrap();
    let url = server.openai_base_url().replace("http://", "ws://") + "/codex/responses";
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let request = json!({"type":"response.create","model":"gpt-test","input":[{
        "type":"additional_tools","role":"developer","tools":[{"type":"custom","name":"exec"}]
    }]});
    socket
        .send(Message::Text(request.to_string().into()))
        .await
        .unwrap();
    let mut before_cut = Vec::new();
    while let Some(Ok(Message::Text(text))) = socket.next().await {
        before_cut.push(serde_json::from_str::<Value>(&text).unwrap());
    }
    assert!(!before_cut.is_empty());
    assert!(
        !before_cut
            .iter()
            .any(|event| event["item"]["type"] == "custom_tool_call"),
        "no Python call may be admitted before a retry"
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(
        server.openai_base_url().replace("http://", "ws://") + "/codex/responses",
    )
    .await
    .unwrap();
    socket
        .send(Message::Text(request.to_string().into()))
        .await
        .unwrap();
    let retry = read_turn(&mut socket).await;
    assert!(
        retry
            .iter()
            .any(|event| event["type"] == "response.completed")
    );
    assert!(retry.iter().any(|event| {
        event["item"]["input"]
            .as_str()
            .is_some_and(|code| code.contains("chat.send("))
    }));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn forty_calls_compaction_and_clarifying_scenarios_are_protocol_items() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let client = reqwest::Client::new();

    let mut config = FakeModelConfig::seeded(1);
    config.scenario = Scenario::FortyToolCalls;
    let forty = FakeModel::start(config).await.unwrap();
    let events = openai_events(
        &client,
        &forty,
        json!({"model":"gpt-test","input":[{
            "type":"additional_tools","role":"developer",
            "tools":[{"type":"custom","name":"exec"}]
        }]}),
    )
    .await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["item"]["type"] == "custom_tool_call"
                && event["type"] == "response.output_item.done")
            .count(),
        1
    );
    let code = events
        .iter()
        .find(|event| {
            event["item"]["type"] == "custom_tool_call"
                && event["type"] == "response.output_item.done"
        })
        .unwrap()["item"]["input"]
        .as_str()
        .unwrap();
    assert!(code.contains("rho-fake-call-0"));
    let next = openai_events(&client, &forty, json!({"model":"gpt-test","input":[
        {"type":"additional_tools","role":"developer","tools":[{"type":"custom","name":"exec"}]},
        {"type":"custom_tool_call_output","call_id":"call_fake_0_0","output":"rho-fake-call-0"}
    ]})).await;
    assert_eq!(
        next.iter()
            .filter(|event| event["item"]["type"] == "custom_tool_call"
                && event["type"] == "response.output_item.done")
            .count(),
        1
    );
    forty.shutdown().await.unwrap();

    let mut config = FakeModelConfig::seeded(2);
    config.scenario = Scenario::ReasoningCompaction;
    let compact = FakeModel::start(config).await.unwrap();
    let events = openai_events(&client, &compact, json!({"model":"gpt-test"})).await;
    assert!(events.iter().any(|event| {
        event["type"] == "response.output_item.done"
            && event["item"]["type"] == "reasoning"
            && event["item"]["encrypted_content"].is_string()
    }));
    assert!(events.iter().any(|event| {
        event["type"] == "response.output_item.done"
            && event["item"]["type"] == "compaction"
            && event["item"]["encrypted_content"].is_string()
    }));
    compact.shutdown().await.unwrap();

    let mut config = FakeModelConfig::seeded(3);
    config.scenario = Scenario::ClarifyingQuestion;
    let clarifying = FakeModel::start(config).await.unwrap();
    let events = openai_events(
        &client,
        &clarifying,
        json!({"model":"gpt-test","tools":[{"type":"custom","name":"exec"}],"input":[{"role":"user","content":"[#57 tide@lab] Fix flaky tests"}]}),
    )
    .await;
    let code = events
        .iter()
        .find(|event| {
            event["type"] == "response.output_item.done"
                && event["item"]["type"] == "custom_tool_call"
        })
        .unwrap()["item"]["input"]
        .as_str()
        .unwrap();
    assert!(code.contains("chat.send("));
    assert!(code.contains("end_turn()"));
    assert!(code.contains("clarify"));
    assert!(code.contains(r#"thread=57)"#));
    clarifying.shutdown().await.unwrap();
}

#[test]
fn huge_tool_output_population_has_documented_exact_landmarks() {
    let mut values = (0..100)
        .map(|attempt| synthetic_result_bytes(Scenario::HugeToolOutput, 37, attempt))
        .collect::<Vec<_>>();
    values.sort_unstable();
    assert_eq!(values.iter().filter(|&&value| value == 227).count(), 89);
    assert_eq!(values[49], 227);
    assert_eq!(values[89], 13_097);
    assert_eq!(values[99], 170_448);
    assert_eq!(values.iter().sum::<usize>() / values.len(), 4_047);
}

#[tokio::test]
async fn slow_trickle_uses_word_chunks_at_three_hundred_milliseconds() {
    let mut config = FakeModelConfig::seeded(9);
    config.scenario = Scenario::SlowTrickle;
    config.timing.mode = super::TimingMode::Timed;
    assert_eq!(
        super::chunks("one two three", &config, 0),
        ["one ", "two ", "three"]
    );

    let event = json!({"type":"response.output_text.delta","delta":"one "});
    let started = tokio::time::Instant::now();
    super::delay(&config, 0, &event).await;
    assert!(started.elapsed() >= std::time::Duration::from_millis(280));
}

async fn openai_events(client: &reqwest::Client, server: &FakeModel, request: Value) -> Vec<Value> {
    let body = client
        .post(format!("{}/codex/responses", server.openai_base_url()))
        .json(&request)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    body.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(|data| serde_json::from_str(data).unwrap())
        .collect()
}

#[tokio::test]
async fn real_tool_rounds_requires_each_output_before_advancing() {
    let rounds = 300;
    let mut config = FakeModelConfig::seeded(0);
    config.scenario = Scenario::RealToolRounds;
    config.real_tool_rounds = rounds;
    let server = FakeModel::start(config).await.unwrap();
    let url = server.openai_base_url().replace("http://", "ws://") + "/codex/responses";
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    for step in 0..=rounds {
        let input = if step == 0 {
            vec![json!({"role":"user","content":"exercise real tools"})]
        } else {
            vec![
                json!({"type":"custom_tool_call_output","call_id":format!("call_fake_{}_0",step-1),
                "output":format!("Process exited with code 0\nrho-e2e-step-{step}:ok\n")}),
            ]
        };
        socket
            .send(Message::Text(
                json!({"type":"response.create","model":"fake",
            "input":input,
            "tools":if step == 0 { vec![json!({"type":"custom","name":"exec"})] } else { vec![] },
            "previous_response_id":if step == 0 { None } else { Some(format!("resp_fake_{:016x}_{}",0,step-1)) }})
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        let events = read_turn(&mut socket).await;
        let code: String = events
            .iter()
            .filter(|event| event["type"] == "response.custom_tool_call_input.delta")
            .filter_map(|event| event["delta"].as_str())
            .collect();
        if step < rounds {
            assert!(code.contains("await command("), "{code}");
            assert!(
                code.contains(&format!("rho-e2e-step-{}:ok", step + 1)),
                "{code}"
            );
        } else {
            assert!(code.contains("chat.send("));
            assert!(code.contains("end_turn()"));
        }
    }
    let metrics = server.metrics();
    assert_eq!(metrics.requests, rounds as u64 + 1);
    assert_eq!(metrics.idle_gaps_us.len(), rounds);
    assert!(
        metrics
            .request_window_us
            .abs_diff(metrics.busy_us + metrics.idle_us)
            <= 1
    );
    socket
        .send(Message::Text(
            json!({"type":"response.create","model":"fake",
                "tools":[{"type":"custom","name":"exec"}],
                "input":[{"type":"custom_tool_call_output","output":"rho-e2e-step-1:ok"},
                         {"type":"custom_tool_call_output","output":"Process exited with code 1"}]
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let mut failed = false;
    for _ in 0..2 {
        let event: Value =
            serde_json::from_str(&socket.next().await.unwrap().unwrap().into_text().unwrap())
                .unwrap();
        failed |= event["type"] == "response.failed";
    }
    assert!(failed, "must not advance based on stale successful output");
    server.shutdown().await.unwrap();
}

#[test]
fn request_timing_counts_overlap_once_and_closes_cancelled_requests() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;
    let metrics = Arc::new(super::Metrics::default());
    let ordinal = AtomicU64::new(0);
    let (_, first) = super::begin_request(&metrics, &ordinal);
    let (_, second) = super::begin_request(&metrics, &ordinal);
    drop(first); // aborted handler/body
    assert_eq!(super::snapshot(&metrics).active_requests, 1);
    super::end_request(second, true);
    let snapshot = super::snapshot(&metrics);
    assert_eq!(snapshot.active_requests, 0);
    assert_eq!(snapshot.completed_turns, 1);
    assert_eq!(snapshot.peak_active_requests, 2);
    assert_eq!(snapshot.idle_us, 0);
    assert_eq!(snapshot.busy_us, snapshot.request_window_us);
    let (_, third) = super::begin_request(&metrics, &ordinal);
    drop(third);
    assert_eq!(super::snapshot(&metrics).idle_gaps_us.len(), 1);
}

#[test]
fn the_topic_is_that_of_the_newest_message() {
    let request: OpenAiRequest = serde_json::from_value(json!({"input":[
        {"role":"user","content":[{"type":"input_text","text":"[#3 rho › first] Message from the user:\nhi"}]},
        {"role":"user","content":[{"type":"input_text","text":"[#12 rho › second] Message from the user:\nmore [# not a topic"}]},
    ]}))
    .unwrap();
    assert_eq!(newest_topic(&request), Some(12));
    let none: OpenAiRequest = serde_json::from_value(json!({"input":[]})).unwrap();
    assert_eq!(newest_topic(&none), None);
}
