use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::Request;
use axum::routing::any;

use super::*;

/// A Zulip whose first queue answers one batch, a heartbeat among it, and
/// then is gone; its second queue answers one more event and then waits.
/// Records each request: path, the queue and `last_event_id` asked for.
async fn fake_zulip() -> (reqwest::Url, Arc<Mutex<Vec<String>>>) {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = seen.clone();
    let registered = Arc::new(Mutex::new(0));
    let app = Router::new().fallback(any(move |request: Request| {
        let (record, registered) = (record.clone(), registered.clone());
        async move {
            let (parts, body) = request.into_parts();
            assert_eq!(
                parts.headers["authorization"],
                "Basic Ym90QGV4YW1wbGUuY29tOmhvc3Qta2V5"
            );
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let query = parts.uri.query().unwrap_or_default().to_owned();
            record.lock().unwrap().push(format!("{} {}", parts.uri.path(), query));
            if parts.uri.path() == "/api/v1/register" {
                let body = String::from_utf8(body.to_vec()).unwrap();
                assert!(body.contains("all_public_streams=true"), "{body}");
                let mut n = registered.lock().unwrap();
                *n += 1;
                return axum::Json(json!({"result": "success", "queue_id": format!("q{n}"), "last_event_id": -1}));
            }
            let reply = match query.as_str() {
                "queue_id=q1&last_event_id=-1" => json!({"result": "success", "events": [
                    {"type": "heartbeat", "id": 0},
                    {"type": "message", "id": 1, "message": {"id": 10}},
                ]}),
                "queue_id=q1&last_event_id=1" => json!({"result": "error", "code": "BAD_EVENT_QUEUE_ID", "msg": "Bad event queue ID: q1"}),
                "queue_id=q2&last_event_id=-1" => json!({"result": "success", "events": [
                    {"type": "reaction", "op": "add", "id": 0, "message_id": 10},
                ]}),
                _ => {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    json!({"result": "success", "events": []})
                }
            };
            axum::Json(reply)
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

#[tokio::test]
async fn keeps_the_queues_events_and_says_when_a_lost_queue_lost_events() {
    // The host installs the provider at start; tests in this process may
    // not have yet.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let (site, seen) = fake_zulip().await;
    let events = Arc::new(Events::default());
    let start = events.wait(None, Duration::ZERO).await;
    let credentials: CredentialsProvider = Arc::new(move || {
        Some(Credentials {
            site: site.clone(),
            email: "bot@example.com".to_owned(),
            api_key: "host-key".to_owned(),
        })
    });
    let queue = tokio::spawn(run_event_queue(events.clone(), credentials));

    let mut got = Vec::new();
    let mut cursor = start["cursor"].as_str().unwrap().to_owned();
    while got.len() < 3 {
        let reply = events.wait(Some(&cursor), Duration::from_secs(5)).await;
        assert_eq!(reply["truncated"], false);
        cursor = reply["cursor"].as_str().unwrap().to_owned();
        got.extend(reply["events"].as_array().unwrap().iter().cloned());
    }
    queue.abort();

    assert_eq!(
        got,
        [
            json!({"type": "message", "id": 1, "message": {"id": 10}}),
            json!({"type": "rho_truncated"}),
            json!({"type": "reaction", "op": "add", "id": 0, "message_id": 10}),
        ]
    );
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[..5],
        [
            "/api/v1/register ",
            "/api/v1/events queue_id=q1&last_event_id=-1",
            "/api/v1/events queue_id=q1&last_event_id=1",
            "/api/v1/register ",
            "/api/v1/events queue_id=q2&last_event_id=-1",
        ]
    );
}
