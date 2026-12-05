use std::sync::Mutex;

use axum::extract::Request;
use serde_json::{Value, json};

use super::*;

/// What the fake Zulip saw: method, path and query, auth, content type,
/// body.
type Seen = Arc<Mutex<Vec<(String, String, String, String, String)>>>;

/// A Zulip that records each request and answers it with a rate limit.
async fn fake_zulip() -> (Url, Seen) {
    let seen: Seen = Arc::default();
    let record = seen.clone();
    let app = Router::new().fallback(any(move |request: Request| {
        let record = record.clone();
        async move {
            let (parts, body) = request.into_parts();
            let header = |name| {
                parts
                    .headers
                    .get(name)
                    .map(|v: &HeaderValue| v.to_str().unwrap().to_owned())
                    .unwrap_or_default()
            };
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            record.lock().unwrap().push((
                parts.method.to_string(),
                parts.uri.to_string(),
                header(header::AUTHORIZATION),
                header(header::CONTENT_TYPE),
                String::from_utf8(body.to_vec()).unwrap(),
            ));
            (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "7"), (header::SET_COOKIE, "b=1")],
                axum::Json(
                    json!({"result": "error", "code": "RATE_LIMIT_HIT", "msg": "slow down"}),
                ),
            )
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

fn installed(site: Url) -> CredentialsProvider {
    Arc::new(move || {
        Some(Credentials {
            site: site.clone(),
            email: "bot@example.com".to_owned(),
            api_key: "host-key".to_owned(),
        })
    })
}

async fn server(credentials: CredentialsProvider, events: Arc<Events>) -> String {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let app = router(credentials, events);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

/// `bot@example.com:host-key`, as basic auth sends it.
const HOST_AUTH: &str = "Basic Ym90QGV4YW1wbGUuY29tOmhvc3Qta2V5";

#[tokio::test]
async fn forwards_calls_signed_as_the_bot_in_place_of_the_agent() {
    let (zulip, seen) = fake_zulip().await;
    let server = server(installed(zulip), Arc::default()).await;

    let response = reqwest::Client::new()
        .patch(format!("{server}/api/v1/messages/42?topic=moved"))
        .basic_auth("agent@example.com", Some("agent-key"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body("propagate_mode=change_all")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()[header::RETRY_AFTER], "7");
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    assert_eq!(
        response.json::<Value>().await.unwrap()["code"],
        "RATE_LIMIT_HIT"
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [(
            "PATCH".to_owned(),
            "/api/v1/messages/42?topic=moved".to_owned(),
            HOST_AUTH.to_owned(),
            "application/x-www-form-urlencoded".to_owned(),
            "propagate_mode=change_all".to_owned(),
        )]
    );
}

#[tokio::test]
async fn forwards_only_listed_endpoints() {
    let (zulip, seen) = fake_zulip().await;
    let server = server(installed(zulip), Arc::default()).await;
    let client = reqwest::Client::new();

    for (method, path) in [
        (Method::POST, "users"),
        (Method::DELETE, "users/7"),
        (Method::GET, "users/me/apikey"),
        (Method::GET, "messages/abc"),
        (Method::GET, "messages/"),
        (Method::GET, "messages/1/2"),
        (Method::PUT, "messages/1"),
        (Method::POST, "users/me/subscriptions/properties"),
        (Method::GET, "user_uploads"),
        (Method::GET, "user_uploads/2/ab/report.txt"),
        (Method::GET, "realm/emoji/x"),
    ] {
        let response = client
            .request(method.clone(), format!("{server}/api/v1/{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(body["code"], "RHO_ENDPOINT_UNAVAILABLE", "{method} {path}");
        assert_eq!(body["result"], "error");
    }
    assert!(seen.lock().unwrap().is_empty());

    let listed = [
        (Method::GET, "users/me"),
        (Method::GET, "messages/17"),
        (Method::DELETE, "messages/17/reactions"),
        (Method::GET, "users/me/3/topics"),
    ];
    for (method, path) in &listed {
        client
            .request(method.clone(), format!("{server}/api/v1/{path}"))
            .send()
            .await
            .unwrap();
    }
    let forwarded: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.0, r.1))
        .collect();
    assert_eq!(
        forwarded,
        listed.map(|(method, path)| format!("{method} /api/v1/{path}"))
    );
}

#[tokio::test]
async fn refuses_argument_names_the_endpoint_does_not_take() {
    let (zulip, seen) = fake_zulip().await;
    let server = server(installed(zulip), Arc::default()).await;
    let client = reqwest::Client::new();
    let post = |query: &str, content_type: &str, body: &str| {
        client
            .post(format!("{server}/api/v1/messages{query}"))
            .header(header::CONTENT_TYPE, content_type)
            .body(body.to_owned())
            .send()
    };
    let form = "application/x-www-form-urlencoded";

    for (request, error) in [
        (
            post("", form, "type=stream&to=dev&subject=x&content=hi"),
            "POST messages takes no subject",
        ),
        (
            post("?topik=x&zz=1", form, "to=dev"),
            "POST messages takes no topik, zz",
        ),
        (
            post("", form, "to=dev&api_key=other"),
            "POST messages takes no api_key",
        ),
        (
            post("", "application/json", r#"{"to":"dev"}"#),
            r#"unsupported content type "application/json""#,
        ),
    ] {
        let response = request.await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(body["code"], "RHO_INVALID_ARGUMENTS");
        assert_eq!(body["msg"], error);
    }
    assert!(seen.lock().unwrap().is_empty());

    post(
        "?topic=x",
        form,
        "type=stream&to=dev&content=hi&widget_content=%7B%7D",
    )
    .await
    .unwrap();
    client
        .post(format!("{server}/api/v1/user_uploads"))
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=x")
        .body("--x--")
        .send()
        .await
        .unwrap();
    let forwarded: Vec<String> = seen.lock().unwrap().iter().map(|r| r.1.clone()).collect();
    assert_eq!(
        forwarded,
        ["/api/v1/messages?topic=x", "/api/v1/user_uploads"]
    );
}

#[tokio::test]
async fn without_credentials_nothing_is_forwarded() {
    let (_, seen) = fake_zulip().await;
    let server = server(Arc::new(|| None), Arc::default()).await;
    for url in [
        format!("{server}/api/v1/users/me"),
        format!("{server}/rho/events?timeout=0"),
    ] {
        let response = reqwest::get(&url).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{url}");
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(body["code"], "RHO_NO_ZULIP_CREDENTIALS", "{url}");
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rho_events_long_polls_the_buffer() {
    let (zulip, seen) = fake_zulip().await;
    let events = Arc::new(Events::default());
    let server = server(installed(zulip), events.clone()).await;
    let poll = |query: String| {
        let server = server.clone();
        async move {
            reqwest::get(format!("{server}/rho/events?{query}"))
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };

    let start = poll("timeout=0".into()).await;
    assert_eq!(start["result"], "success");
    assert_eq!(start["events"], json!([]));
    assert!(start.get("ok").is_none());
    let cursor = start["cursor"].as_str().unwrap().to_owned();
    let pusher = events.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        pusher.push(json!({"type": "reaction", "op": "add", "message_id": 5}));
    });
    let reply = poll(format!("cursor={cursor}&timeout=5")).await;
    assert_eq!(
        reply["events"],
        json!([{"type": "reaction", "op": "add", "message_id": 5}])
    );
    assert_eq!(reply["truncated"], false);
    assert_eq!(poll("timeout=-1".into()).await["result"], "error");
    assert!(seen.lock().unwrap().is_empty());
}

/// A Zulip that hosts one upload: the API gives the bot, and only the bot,
/// a temporary URL, which serves the bytes.
async fn zulip_with_an_upload() -> (Url, Seen) {
    let seen: Seen = Arc::default();
    let record = seen.clone();
    let app = Router::new().fallback(any(move |request: Request| {
        let record = record.clone();
        async move {
            let auth = request
                .headers()
                .get(header::AUTHORIZATION)
                .map(|v| v.to_str().unwrap().to_owned())
                .unwrap_or_default();
            let uri = request.uri().to_string();
            record.lock().unwrap().push((
                request.method().to_string(),
                uri.clone(),
                auth.clone(),
                String::new(),
                String::new(),
            ));
            match uri.as_str() {
                "/api/v1/user_uploads/2/ab/report.txt" if auth == HOST_AUTH => axum::Json(
                    json!({"result": "success", "msg": "", "url": "/user_uploads/temporary/T0K/report.txt"}),
                )
                .into_response(),
                "/api/v1/user_uploads/2/ab/gone.txt" => (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({"result": "error", "code": "BAD_REQUEST", "msg": "Invalid upload"})),
                )
                    .into_response(),
                "/api/v1/user_uploads/2/ab/hidden.txt" => (
                    StatusCode::FORBIDDEN,
                    [(header::CONTENT_TYPE, "text/html")],
                    "<p>You are not authorized to view this file.</p>",
                )
                    .into_response(),
                "/api/v1/user_uploads/2/ab/elsewhere.txt" => axum::Json(
                    json!({"result": "success", "msg": "", "url": "https://evil.example/x"}),
                )
                .into_response(),
                "/user_uploads/temporary/T0K/report.txt" => {
                    ([(header::CONTENT_TYPE, "text/plain")], "the report").into_response()
                }
                _ => StatusCode::IM_A_TEAPOT.into_response(),
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

#[tokio::test]
async fn downloads_an_upload_through_its_temporary_url() {
    let (zulip, seen) = zulip_with_an_upload().await;
    let server = server(installed(zulip), Arc::default()).await;
    let download = |path: &str| {
        reqwest::Client::new()
            .get(format!("{server}/rho/download"))
            .query(&[("path", path)])
            .send()
    };

    let response = download("/user_uploads/2/ab/report.txt").await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "text/plain");
    assert_eq!(response.text().await.unwrap(), "the report");
    let asked: Vec<(String, String)> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|(_, uri, auth, _, _)| (uri.clone(), auth.clone()))
        .collect();
    // The temporary URL is fetched without the key.
    assert_eq!(
        asked,
        [
            (
                "/api/v1/user_uploads/2/ab/report.txt".to_owned(),
                HOST_AUTH.to_owned()
            ),
            (
                "/user_uploads/temporary/T0K/report.txt".to_owned(),
                String::new()
            ),
        ]
    );

    let gone = download("/user_uploads/2/ab/gone.txt").await.unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    assert_eq!(gone.json::<Value>().await.unwrap()["msg"], "Invalid upload");
    let hidden = download("/user_uploads/2/ab/hidden.txt").await.unwrap();
    assert_eq!(hidden.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        hidden.json::<Value>().await.unwrap()["code"],
        "RHO_DOWNLOAD_FAILED"
    );
    let elsewhere = download("/user_uploads/2/ab/elsewhere.txt").await.unwrap();
    assert_eq!(elsewhere.status(), StatusCode::BAD_GATEWAY);

    seen.lock().unwrap().clear();
    for path in [
        "/user_uploads/2/../../api/v1/users/me/apikey",
        "/api/v1/users/me",
        "user_uploads/2/ab/report.txt",
        "/user_uploads/2/ab/report.txt?x=1",
        "/user_uploads//report.txt",
    ] {
        let refused = download(path).await.unwrap();
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{path}");
    }
    let missing = reqwest::get(format!("{server}/rho/download"))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    assert!(seen.lock().unwrap().is_empty());
}
