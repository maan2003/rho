//! The bot's Zulip events: the host registers one event queue for the bot
//! and long-polls it for as long as it runs, keeping the events in the
//! same in-memory buffer the Slack server keeps, the bot's own too: who
//! hears what is for the workset to decide. Agents long-poll that buffer
//! with `/rho/events`.
//!
//! The queue hears messages of every public channel (`all_public_streams`)
//! and, as Zulip sends them, edits and moves, reactions, the bot's
//! subscriptions, and channels created, renamed and deleted. When Zulip drops
//! the queue, the host registers another and says so with `{"type":
//! "rho_truncated"}`: events in between are lost, and the agent reads Zulip
//! itself.

use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use reqwest::Client;
use serde_json::{Value, json};

use crate::{Credentials, CredentialsProvider, Events};

/// The event types the queue asks for.
const EVENT_TYPES: &str = r#"["message","update_message","reaction","subscription","stream"]"#;

/// How long one poll of the queue may take: Zulip answers within about a
/// minute, with a heartbeat if nothing happened.
const POLL_TIMEOUT: Duration = Duration::from_secs(120);

/// How often the loop checks that the credentials are still installed
/// while it has none.
const CREDENTIALS_CHECK: Duration = Duration::from_secs(10);

/// Holds the bot's event queue for as long as the host runs: registers
/// it, polls it, and registers again when Zulip drops it or `rho zulip
/// init` installs other credentials.
pub async fn run_event_queue(events: std::sync::Arc<Events>, credentials: CredentialsProvider) {
    let client = Client::builder()
        .timeout(POLL_TIMEOUT)
        .build()
        .expect("static Zulip HTTP client configuration is valid");
    let mut reported = false;
    // Whether a queue existed before: losing it loses events.
    let mut had_queue = false;
    loop {
        let Some(installed) = credentials() else {
            tokio::time::sleep(CREDENTIALS_CHECK).await;
            continue;
        };
        match hold(&events, &client, &installed, &credentials, &mut had_queue).await {
            Ok(()) => reported = false,
            Err(error) => {
                if !reported {
                    tracing::warn!(error = format!("{error:#}"), "zulip event queue");
                    reported = true;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

/// One queue, until Zulip drops it or the credentials change. A network
/// failure while polling is retried on the same queue.
async fn hold(
    events: &Events,
    client: &Client,
    installed: &Credentials,
    credentials: &CredentialsProvider,
    had_queue: &mut bool,
) -> Result<()> {
    let registered = request(
        client,
        installed,
        reqwest::Method::POST,
        "register",
        &[
            ("event_types", EVENT_TYPES),
            ("all_public_streams", "true"),
            ("apply_markdown", "false"),
            ("client_gravatar", "true"),
            ("fetch_event_types", "[]"),
        ],
    )
    .await?;
    let queue = registered["queue_id"]
        .as_str()
        .context("register gave no queue_id")?
        .to_owned();
    let mut last = registered["last_event_id"].as_i64().unwrap_or(-1);
    if std::mem::replace(had_queue, true) {
        events.push(json!({"type": "rho_truncated"}));
    }
    let mut failing = false;
    loop {
        if credentials().as_ref() != Some(installed) {
            return Ok(());
        }
        let last_text = last.to_string();
        let reply = request(
            client,
            installed,
            reqwest::Method::GET,
            "events",
            &[("queue_id", &queue), ("last_event_id", &last_text)],
        )
        .await;
        let reply = match reply {
            Ok(reply) => {
                failing = false;
                reply
            }
            Err(error) if error.downcast_ref::<QueueGone>().is_some() => return Ok(()),
            Err(error) => {
                if !failing {
                    tracing::warn!(
                        error = format!("{error:#}"),
                        "polling the zulip event queue"
                    );
                    failing = true;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        for event in reply["events"].as_array().into_iter().flatten() {
            if let Some(id) = event["id"].as_i64() {
                last = last.max(id);
            }
            if event["type"] != "heartbeat" {
                events.push(event.clone());
            }
        }
    }
}

/// Zulip no longer has the queue: it expired, or the server restarted.
#[derive(Debug)]
struct QueueGone;

impl std::fmt::Display for QueueGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the event queue is gone")
    }
}

impl std::error::Error for QueueGone {}

async fn request(
    client: &Client,
    credentials: &Credentials,
    method: reqwest::Method,
    endpoint: &str,
    form: &[(&str, &str)],
) -> Result<Value> {
    let url = credentials.site.join(&format!("api/v1/{endpoint}"))?;
    let request = client
        .request(method.clone(), url)
        .basic_auth(&credentials.email, Some(&credentials.api_key));
    let request = if method == reqwest::Method::GET {
        request.query(form)
    } else {
        request.form(form)
    };
    let reply: Value = request
        .send()
        .await
        .with_context(|| format!("calling {endpoint}"))?
        .json()
        .await
        .with_context(|| format!("reading {endpoint}"))?;
    if reply["result"] != "success" {
        if reply["code"] == "BAD_EVENT_QUEUE_ID" {
            return Err(QueueGone.into());
        }
        bail!("{endpoint}: {} {}", reply["code"], reply["msg"]);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests;
