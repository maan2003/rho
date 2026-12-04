//! The agent host's Zulip server.
//!
//! Agents call Zulip's REST API over this Unix socket, through `rho_zulip`
//! in the notebook (`agent-host/rho-notebook/src/rho_zulip`). The server
//! signs each call as the host's bot, so no agent holds its API key, and
//! forwards only the endpoints in `endpoints.json`, with the arguments each
//! takes: reads and the writes agents need to work with people. Zulip
//! validates the values.
//!
//! `GET /rho/events` is the server's own: it long-polls the events of the
//! bot's event queue, which the host holds (see [`events`]). So is
//! `GET /rho/download?path=/user_uploads/...`: the bytes of a file the
//! organization hosts, which only a signed-in user can read.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use reqwest::{Client, Url};
use serde_json::json;
use tokio::net::UnixListener;

mod events;

pub use events::run_event_queue;
pub use slack_server::Events;

/// Where the bot is and who it is: the organization's URL, such as
/// `https://chat.example.com/`, and the bot's email and API key.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub site: Url,
    pub email: String,
    pub api_key: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("site", &self.site.as_str())
            .field("email", &self.email)
            .finish_non_exhaustive()
    }
}

/// The installed credentials, read for each call: `None` until `rho zulip
/// init` installs them.
pub type CredentialsProvider = Arc<dyn Fn() -> Option<Credentials> + Send + Sync>;

struct AppState {
    client: Client,
    credentials: CredentialsProvider,
    events: Arc<Events>,
}

/// How long `/rho/events` waits when the agent does not say, and at most.
const DEFAULT_WAIT: Duration = Duration::from_secs(20);
const MAX_WAIT: Duration = Duration::from_secs(300);

/// An endpoint agents may call: its method and its path under `/api/v1/`,
/// where `{id}` stands for a number.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Endpoint {
    method: Method,
    segments: Vec<String>,
}

impl Endpoint {
    fn parse(key: &str) -> Self {
        let (method, path) = key.split_once(' ').expect("an endpoint is `METHOD path`");
        Self {
            method: method.parse().expect("an HTTP method"),
            segments: path.split('/').map(str::to_owned).collect(),
        }
    }

    fn matches(&self, method: &Method, path: &str) -> bool {
        if *method != self.method {
            return false;
        }
        let mut given = path.split('/');
        for segment in &self.segments {
            match segment.as_str() {
                "{id}" => match given.next() {
                    Some(part) if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) => {}
                    _ => return false,
                },
                literal => {
                    if given.next() != Some(literal) {
                        return false;
                    }
                }
            }
        }
        given.next().is_none()
    }
}

/// The endpoints agents may call, each with the argument names it takes,
/// from Zulip's API documentation.
fn endpoints() -> &'static Vec<(Endpoint, HashSet<String>)> {
    static ENDPOINTS: OnceLock<Vec<(Endpoint, HashSet<String>)>> = OnceLock::new();
    ENDPOINTS.get_or_init(|| {
        #[derive(serde::Deserialize)]
        struct List {
            endpoints: HashMap<String, HashSet<String>>,
        }
        serde_json::from_str::<List>(include_str!("../endpoints.json"))
            .expect("bundled Zulip endpoint list is valid")
            .endpoints
            .into_iter()
            .map(|(key, arguments)| (Endpoint::parse(&key), arguments))
            .collect()
    })
}

/// The argument names a call sends, from its query and its form body.
/// Zulip ignores names it does not know, so a misspelt `topic` would post
/// to the wrong place or fail later instead of failing here. A multipart
/// body, an upload, is checked by Zulip alone.
fn argument_names(query: &str, headers: &HeaderMap, body: &[u8]) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = url::form_urlencoded::parse(query.as_bytes())
        .map(|(name, _)| name.into_owned())
        .collect();
    if body.is_empty() {
        return Ok(names);
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    match content_type.split(';').next().unwrap_or_default().trim() {
        "application/x-www-form-urlencoded" => {
            names.extend(url::form_urlencoded::parse(body).map(|(name, _)| name.into_owned()))
        }
        "multipart/form-data" => names.push("file".to_owned()),
        other => return Err(format!("unsupported content type {other:?}")),
    }
    Ok(names)
}

pub fn router(credentials: CredentialsProvider, events: Arc<Events>) -> Router {
    let state = Arc::new(AppState {
        client: Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("static Zulip HTTP client configuration is valid"),
        credentials,
        events,
    });
    Router::new()
        .route("/api/v1/{*path}", any(call))
        .route("/rho/events", get(wait_for_events))
        .route("/rho/download", get(download))
        .with_state(state)
}

pub async fn serve(listener: UnixListener, router: Router) -> Result<()> {
    axum::serve(listener, router).await?;
    Ok(())
}

/// Forwards one API call, signed as the bot in place of anything the agent
/// sent.
async fn call(
    State(state): State<Arc<AppState>>,
    Path(path): Path<String>,
    RawQuery(query): RawQuery,
    http_method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((_, arguments)) = endpoints()
        .iter()
        .find(|(endpoint, _)| endpoint.matches(&http_method, &path))
    else {
        return zulip_error(
            StatusCode::NOT_FOUND,
            "RHO_ENDPOINT_UNAVAILABLE",
            &format!("{http_method} {path} is not available to agents"),
        );
    };
    match argument_names(query.as_deref().unwrap_or_default(), &headers, &body) {
        Ok(names) => {
            let unknown: BTreeSet<&str> = names
                .iter()
                .filter(|name| !arguments.contains(*name))
                .map(String::as_str)
                .collect();
            if !unknown.is_empty() {
                let unknown = unknown.into_iter().collect::<Vec<_>>().join(", ");
                return zulip_error(
                    StatusCode::BAD_REQUEST,
                    "RHO_INVALID_ARGUMENTS",
                    &format!("{http_method} {path} takes no {unknown}"),
                );
            }
        }
        Err(error) => return zulip_error(StatusCode::BAD_REQUEST, "RHO_INVALID_ARGUMENTS", &error),
    }
    let Some(credentials) = (state.credentials)() else {
        return zulip_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "RHO_NO_ZULIP_CREDENTIALS",
            NO_CREDENTIALS,
        );
    };
    let mut url = credentials.site.clone();
    url.path_segments_mut()
        .expect("the Zulip site URL can be a base")
        .pop_if_empty()
        .extend(["api", "v1"])
        .extend(path.split('/'));
    url.set_query(query.as_deref());
    let mut request = state
        .client
        .request(http_method, url)
        .basic_auth(&credentials.email, Some(&credentials.api_key))
        .body(body);
    if let Some(content_type) = headers.get(header::CONTENT_TYPE) {
        request = request.header(header::CONTENT_TYPE, content_type);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            return zulip_error(
                StatusCode::BAD_GATEWAY,
                "RHO_ZULIP_UNREACHABLE",
                &format!("{error}"),
            );
        }
    };
    let status = response.status();
    let mut forwarded = HeaderMap::new();
    for name in [header::CONTENT_TYPE, header::RETRY_AFTER] {
        if let Some(value) = response.headers().get(&name) {
            forwarded.insert(name, value.clone());
        }
    }
    match response.bytes().await {
        Ok(body) => (status, forwarded, body).into_response(),
        Err(error) => zulip_error(
            StatusCode::BAD_GATEWAY,
            "RHO_ZULIP_UNREACHABLE",
            &format!("{error}"),
        ),
    }
}

/// `GET /rho/download?path=/user_uploads/...`: the bytes of an uploaded
/// file, as a message links it. Zulip gives the bot a short-lived URL for
/// the file, which the server fetches: the agent needs neither the key nor
/// a way to the organization.
async fn download(State(state): State<Arc<AppState>>, RawQuery(query): RawQuery) -> Response {
    let path = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find(|(key, _)| key == "path")
        .map(|(_, value)| value.into_owned());
    let Some(file) = path
        .as_deref()
        .and_then(|path| path.strip_prefix("/user_uploads/"))
        .filter(|file| {
            !file.contains(['?', '#'])
                && file
                    .split('/')
                    .all(|part| !part.is_empty() && part != ".." && part != ".")
        })
    else {
        return zulip_error(
            StatusCode::BAD_REQUEST,
            "RHO_INVALID_ARGUMENTS",
            "path is a /user_uploads/ path of the organization",
        );
    };
    let Some(credentials) = (state.credentials)() else {
        return zulip_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "RHO_NO_ZULIP_CREDENTIALS",
            NO_CREDENTIALS,
        );
    };
    let mut url = credentials.site.clone();
    url.path_segments_mut()
        .expect("the Zulip site URL can be a base")
        .pop_if_empty()
        .extend(["api", "v1", "user_uploads"])
        .extend(file.split('/'));
    let temporary = async {
        let response = state
            .client
            .get(url)
            .basic_auth(&credentials.email, Some(&credentials.api_key))
            .send()
            .await?;
        let status = response.status();
        Ok::<_, reqwest::Error>((status, response.bytes().await?))
    };
    let (status, body) = match temporary.await {
        Ok(answer) => answer,
        Err(error) => {
            return zulip_error(
                StatusCode::BAD_GATEWAY,
                "RHO_ZULIP_UNREACHABLE",
                &format!("{error}"),
            );
        }
    };
    let reply = serde_json::from_slice::<serde_json::Value>(&body).ok();
    if !status.is_success() {
        // Zulip refuses a file the bot cannot see with a page, not JSON.
        return match reply {
            Some(reply) => (status, axum::Json(reply)).into_response(),
            None => zulip_error(
                status,
                "RHO_DOWNLOAD_FAILED",
                &format!("Zulip answered HTTP {status}"),
            ),
        };
    }
    let temporary = reply
        .as_ref()
        .and_then(|reply| reply["url"].as_str())
        .map(str::to_owned);
    // The URL is a path of the organization: fetched from the site the
    // host knows, never from a host Zulip names.
    let Some(temporary) = temporary.filter(|url| url.starts_with("/user_uploads/temporary/"))
    else {
        return zulip_error(
            StatusCode::BAD_GATEWAY,
            "RHO_ZULIP_UNREACHABLE",
            "Zulip gave no temporary URL for the file",
        );
    };
    let mut url = credentials.site.clone();
    url.set_path(&format!(
        "{}{}",
        url.path().trim_end_matches('/'),
        temporary
    ));
    let response = match state.client.get(url).send().await {
        Ok(response) => response,
        Err(error) => {
            return zulip_error(
                StatusCode::BAD_GATEWAY,
                "RHO_ZULIP_UNREACHABLE",
                &format!("{error}"),
            );
        }
    };
    let status = response.status();
    if !status.is_success() {
        return zulip_error(
            status,
            "RHO_DOWNLOAD_FAILED",
            &format!("Zulip answered HTTP {status}"),
        );
    }
    let mut forwarded = HeaderMap::new();
    if let Some(value) = response.headers().get(header::CONTENT_TYPE) {
        forwarded.insert(header::CONTENT_TYPE, value.clone());
    }
    match response.bytes().await {
        Ok(body) => (status, forwarded, body).into_response(),
        Err(error) => zulip_error(
            StatusCode::BAD_GATEWAY,
            "RHO_ZULIP_UNREACHABLE",
            &format!("{error}"),
        ),
    }
}

const NO_CREDENTIALS: &str = "run `rho zulip init` on the agent host";

/// `/rho/events`: `cursor` and `timeout` (seconds) arrive as query
/// parameters. The reply is the Slack server's, in Zulip's success shape.
async fn wait_for_events(
    State(state): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> Response {
    if (state.credentials)().is_none() {
        return zulip_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "RHO_NO_ZULIP_CREDENTIALS",
            NO_CREDENTIALS,
        );
    }
    let mut cursor = None;
    let mut timeout = DEFAULT_WAIT;
    for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match &*key {
            "cursor" => cursor = Some(value.into_owned()),
            "timeout" => match value.parse::<f64>() {
                Ok(seconds) if seconds >= 0.0 => {
                    timeout = Duration::from_secs_f64(seconds).min(MAX_WAIT)
                }
                _ => return zulip_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "invalid timeout"),
            },
            _ => {}
        }
    }
    let mut reply = state.events.wait(cursor.as_deref(), timeout).await;
    let object = reply
        .as_object_mut()
        .expect("the event buffer answers an object");
    object.remove("ok");
    object.insert("result".to_owned(), json!("success"));
    object.insert("msg".to_owned(), json!(""));
    axum::Json(reply).into_response()
}

/// A failure in Zulip's own shape, so a Zulip client raises on it as on
/// any error Zulip returns.
fn zulip_error(status: StatusCode, code: &str, msg: &str) -> Response {
    let body = json!({ "result": "error", "code": code, "msg": msg }).to_string();
    (
        status,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests;
