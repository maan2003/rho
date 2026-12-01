use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use bytes::{Bytes, BytesMut};
use futures_util::{StreamExt as _, stream};
use serde::Deserialize;

use crate::error::AppError;
use crate::state::{AppState, GitAccess};

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/git/{owner}/{repo}/info/refs", get(advertise_refs))
        .route("/git/{owner}/{repo}/git-receive-pack", post(receive_pack))
        .route("/git/{owner}/{repo}/git-upload-pack", post(upload_pack))
}

#[derive(Deserialize)]
struct ServiceQuery {
    service: String,
}

async fn advertise_refs(
    State(state): State<Arc<AppState>>,
    Path((owner, repo)): Path<(String, String)>,
    Query(query): Query<ServiceQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if !matches!(
        query.service.as_str(),
        "git-receive-pack" | "git-upload-pack"
    ) {
        return Ok((
            StatusCode::BAD_REQUEST,
            "only git-receive-pack and git-upload-pack are supported",
        )
            .into_response());
    }

    let repo = repo.trim_end_matches(".git");
    if let Err(reason) = state.admit(&headers, &owner, repo, GitAccess::Reach).await {
        return Ok((StatusCode::FORBIDDEN, reason).into_response());
    }
    proxy(
        &state,
        reqwest::Method::GET,
        &owner,
        repo,
        "info/refs",
        Some(&format!("service={}", query.service)),
        None,
        headers.get("git-protocol"),
        None,
    )
    .await
}

async fn upload_pack(
    State(state): State<Arc<AppState>>,
    Path((owner, repo)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, AppError> {
    let repo = repo.trim_end_matches(".git");
    if let Err(reason) = state.admit(&headers, &owner, repo, GitAccess::Reach).await {
        return Ok((StatusCode::FORBIDDEN, reason).into_response());
    }
    proxy(
        &state,
        reqwest::Method::POST,
        &owner,
        repo,
        "git-upload-pack",
        None,
        Some(reqwest::Body::wrap_stream(body.into_data_stream())),
        headers.get("git-protocol"),
        headers.get("content-encoding"),
    )
    .await
}

/// A push. Branches other than `main` and `master` go to GitHub freely;
/// a push that also sets `main`, `master` or a tag goes only when the
/// host's gate finds a lease, and is otherwise refused here, ref by ref,
/// in the report Git prints.
async fn receive_pack(
    State(state): State<Arc<AppState>>,
    Path((owner, repo)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, AppError> {
    let repo = repo.trim_end_matches(".git");
    let (commands, body) = read_commands(body).await?;
    let access = access_of(&commands)?;
    if let Err(reason) = state.admit(&headers, &owner, repo, access).await {
        // Git sends the pack before it reads an answer.
        let mut rest = body;
        while let Some(chunk) = rest.next().await {
            chunk?;
        }
        return Ok(refused(&commands, &reason));
    }
    let prefix = stream::once(async move { Ok::<Bytes, axum::Error>(commands.prefix) });
    proxy(
        &state,
        reqwest::Method::POST,
        &owner,
        repo,
        "git-receive-pack",
        None,
        Some(reqwest::Body::wrap_stream(prefix.chain(body))),
        headers.get("git-protocol"),
        headers.get("content-encoding"),
    )
    .await
}

/// A push's commands, and the bytes read to find them.
struct Commands {
    prefix: Bytes,
    parsed: octo_types::ReceivePackCommands,
}

/// Reads the command list at the start of a push, keeping what of the
/// pack came with it in [`Commands::prefix`].
async fn read_commands(body: Body) -> Result<(Commands, axum::body::BodyDataStream), AppError> {
    let mut input = body.into_data_stream();
    let mut prefix = BytesMut::new();
    loop {
        let Some(chunk) = input.next().await else {
            return Err(anyhow::anyhow!("truncated git receive-pack request").into());
        };
        prefix.extend_from_slice(&chunk?);
        if let Some(parsed) =
            octo_types::parse_receive_pack_commands(&prefix).map_err(anyhow::Error::msg)?
        {
            let prefix = prefix.freeze();
            return Ok((Commands { prefix, parsed }, input));
        }
    }
}

/// What a push asks of the gate: [`GitAccess::Protected`] when any ref it
/// sets is `main`, `master` or a tag. A ref that is neither such nor a
/// branch is refused outright.
fn access_of(commands: &Commands) -> Result<GitAccess, AppError> {
    let mut access = GitAccess::Reach;
    for update in &commands.parsed.updates {
        if octo_types::protected_ref(&update.reference) {
            access = GitAccess::Protected;
        } else if !octo_types::agent_pushable_ref(&update.reference) {
            return Err(anyhow::anyhow!(
                "Octo pushes only branches and tags (requested {})",
                update.reference
            )
            .into());
        }
    }
    Ok(access)
}

/// The report of a push refused for `reason`: every ref it would set is
/// rejected, as GitHub rejects a push to a protected branch, so Git prints
/// `! [remote rejected] main -> main (<reason>)`. A refusal reads the same
/// in `report-status` and `report-status-v2`, which Git asks for whenever
/// GitHub offers it. A client that asked for no report reads a plain 403.
fn refused(commands: &Commands, reason: &str) -> Response {
    let capabilities = &commands.parsed.capabilities;
    if !capabilities
        .iter()
        .any(|capability| matches!(capability.as_str(), "report-status" | "report-status-v2"))
    {
        return (StatusCode::FORBIDDEN, reason.to_owned()).into_response();
    }
    let mut report = pkt_line(b"unpack ok\n");
    for update in &commands.parsed.updates {
        report.extend(pkt_line(
            format!("ng {} {reason}\n", update.reference).as_bytes(),
        ));
    }
    report.extend_from_slice(b"0000");
    let body = if capabilities
        .iter()
        .any(|capability| matches!(capability.as_str(), "side-band-64k" | "side-band"))
    {
        let mut banded = vec![1];
        banded.extend(report);
        let mut body = pkt_line(&banded);
        body.extend_from_slice(b"0000");
        body
    } else {
        report
    };
    (
        StatusCode::OK,
        [("content-type", "application/x-git-receive-pack-result")],
        body,
    )
        .into_response()
}

fn pkt_line(payload: &[u8]) -> Vec<u8> {
    let mut line = format!("{:04x}", payload.len() + 4).into_bytes();
    line.extend_from_slice(payload);
    line
}

#[allow(clippy::too_many_arguments)]
async fn proxy(
    state: &AppState,
    method: reqwest::Method,
    owner: &str,
    repo: &str,
    endpoint: &str,
    query: Option<&str>,
    body: Option<reqwest::Body>,
    git_protocol: Option<&axum::http::HeaderValue>,
    content_encoding: Option<&axum::http::HeaderValue>,
) -> Result<Response, AppError> {
    let token = state.get_token().await?;
    let mut url = state.github_git_url(owner, repo, endpoint)?;
    url.set_query(query);
    let credentials =
        base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));

    let mut request = state
        .client
        .request(method, url)
        .header("Authorization", format!("Basic {credentials}"))
        .header("User-Agent", "octo");
    if let Some(git_protocol) = git_protocol {
        request = request.header("Git-Protocol", git_protocol);
    }
    if let Some(content_encoding) = content_encoding {
        request = request.header("Content-Encoding", content_encoding);
    }
    if let Some(body) = body {
        request = request
            .header("Content-Type", format!("application/x-{endpoint}-request"))
            .body(body);
    }
    let response = request.send().await?;
    let status = StatusCode::from_u16(response.status().as_u16())?;
    let mut headers = HeaderMap::new();
    if let Some(value) = response.headers().get("content-type") {
        headers.insert("content-type", value.clone());
    }
    Ok((status, headers, Body::from_stream(response.bytes_stream())).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn advertises_all_upstream_refs() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let refs = Bytes::from_static(
            b"master refs/heads/master\nrho refs/heads/rho/change\ntag refs/tags/v1\n",
        );
        let upstream = Router::new().route(
            "/acme/library.git/info/refs",
            get({
                let refs = refs.clone();
                move || {
                    let refs = refs.clone();
                    async move { (StatusCode::OK, refs) }
                }
            }),
        );
        let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let upstream_task =
            tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });

        let octo = crate::router(
            Arc::new(|| Ok("test-token".to_owned())),
            crate::open_gate(),
            reqwest::Url::parse(&format!("http://{upstream_addr}")).unwrap(),
        );
        let octo_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let octo_addr = octo_listener.local_addr().unwrap();
        let octo_task =
            tokio::spawn(async move { axum::serve(octo_listener, octo).await.unwrap() });

        let response = reqwest::get(format!(
            "http://{octo_addr}/git/acme/library.git/info/refs?service=git-upload-pack"
        ))
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.bytes().await.unwrap(), refs);

        octo_task.abort();
        upstream_task.abort();
    }

    #[tokio::test]
    async fn forwards_git_protocol_and_content_encoding() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let (seen_tx, seen_rx) = tokio::sync::oneshot::channel();
        let seen_tx = Arc::new(std::sync::Mutex::new(Some(seen_tx)));
        let upstream = Router::new().route(
            "/acme/library.git/git-upload-pack",
            post({
                let seen_tx = seen_tx.clone();
                move |headers: HeaderMap, body: Bytes| {
                    let seen_tx = seen_tx.clone();
                    async move {
                        seen_tx
                            .lock()
                            .unwrap()
                            .take()
                            .unwrap()
                            .send((
                                headers.get("git-protocol").cloned(),
                                headers.get("content-encoding").cloned(),
                                body,
                            ))
                            .unwrap();
                        StatusCode::OK
                    }
                }
            }),
        );
        let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let upstream_task =
            tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });

        let octo = crate::router(
            Arc::new(|| Ok("test-token".to_owned())),
            crate::open_gate(),
            reqwest::Url::parse(&format!("http://{upstream_addr}")).unwrap(),
        );
        let octo_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let octo_addr = octo_listener.local_addr().unwrap();
        let octo_task =
            tokio::spawn(async move { axum::serve(octo_listener, octo).await.unwrap() });

        let body = Bytes::from_static(b"compressed git request");
        let response = reqwest::Client::new()
            .post(format!(
                "http://{octo_addr}/git/acme/library/git-upload-pack"
            ))
            .header("Git-Protocol", "version=2")
            .header("Content-Encoding", "gzip")
            .body(body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let (protocol, encoding, forwarded_body) = seen_rx.await.unwrap();
        assert_eq!(protocol.unwrap(), "version=2");
        assert_eq!(encoding.unwrap(), "gzip");
        assert_eq!(forwarded_body, body);

        octo_task.abort();
        upstream_task.abort();
    }

    const ZERO: &str = "0000000000000000000000000000000000000000";
    const ONE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// A push's command list setting each of `refs`, with `capabilities`
    /// on the first, then a stand-in for the pack.
    fn push(refs: &[&str], capabilities: &str) -> Vec<u8> {
        let mut body = Vec::new();
        for (at, reference) in refs.iter().enumerate() {
            let payload = match at {
                0 => format!("{ZERO} {ONE} {reference}\0{capabilities}\n"),
                _ => format!("{ZERO} {ONE} {reference}\n"),
            };
            body.extend(format!("{:04x}{payload}", payload.len() + 4).into_bytes());
        }
        body.extend(b"0000PACK-bytes");
        body
    }

    type Asked = Arc<std::sync::Mutex<Vec<(Option<String>, String, GitAccess)>>>;

    /// Octo before an upstream that counts the pushes it is handed, with a
    /// gate that records what it was asked and refuses protected access
    /// unless `leased`.
    async fn octo(leased: bool) -> (String, Asked, Arc<std::sync::atomic::AtomicUsize>) {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let pushed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let upstream = Router::new()
            .route(
                "/acme/library.git/info/refs",
                get(|| async {
                    // An empty repository, offering what GitHub offers.
                    let mut body = pkt_line(b"# service=git-receive-pack\n");
                    body.extend(b"0000");
                    body.extend(pkt_line(
                        format!(
                            "{ZERO} capabilities^{{}}\0report-status report-status-v2 \
                             delete-refs side-band-64k quiet atomic ofs-delta agent=github\n"
                        )
                        .as_bytes(),
                    ));
                    body.extend(b"0000");
                    (
                        [(
                            "content-type",
                            "application/x-git-receive-pack-advertisement",
                        )],
                        body,
                    )
                }),
            )
            .route(
                "/acme/library.git/git-receive-pack",
                post({
                    let pushed = pushed.clone();
                    move |_: Bytes| {
                        pushed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        async { (StatusCode::OK, "forwarded") }
                    }
                }),
            );
        let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });
        let asked: Asked = Arc::default();
        let gate: crate::Gate = {
            let asked = asked.clone();
            Arc::new(move |agent, repo, access| {
                asked.lock().unwrap().push((agent, repo, access));
                Box::pin(async move {
                    match access {
                        GitAccess::Protected if !leased => {
                            Err("main push needs allow main pushes".to_owned())
                        }
                        _ => Ok(()),
                    }
                })
            })
        };
        let octo = crate::router(
            Arc::new(|| Ok("test-token".to_owned())),
            gate,
            reqwest::Url::parse(&format!("http://{upstream_addr}")).unwrap(),
        );
        let octo_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let octo_addr = octo_listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(octo_listener, octo).await.unwrap() });
        (format!("http://{octo_addr}"), asked, pushed)
    }

    async fn send(octo: &str, body: Vec<u8>) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!("{octo}/git/acme/library.git/git-receive-pack"))
            .header("x-rho-agent", "00img8eiae3n")
            .body(body)
            .send()
            .await
            .unwrap()
    }

    /// A feature branch needs no lease: it goes to GitHub, and the gate
    /// only hears that the agent reached the repository.
    #[tokio::test]
    async fn a_feature_branch_push_needs_no_lease() {
        let (octo, asked, pushed) = octo(false).await;
        let response = send(&octo, push(&["refs/heads/feature/x"], "report-status")).await;
        assert_eq!(response.text().await.unwrap(), "forwarded");
        assert_eq!(pushed.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            *asked.lock().unwrap(),
            [(
                Some("00img8eiae3n".to_owned()),
                "acme/library".to_owned(),
                GitAccess::Reach
            )]
        );
    }

    /// Without a lease, `main` (even behind a feature branch), `master`
    /// and a tag are refused before GitHub hears of them, every ref with
    /// the reason, in the side band Git reads its report from.
    #[tokio::test]
    async fn a_protected_push_without_a_lease_is_refused_ref_by_ref() {
        let (octo, asked, pushed) = octo(false).await;
        for refs in [
            &["refs/heads/main"][..],
            &["refs/heads/feature/x", "refs/heads/main"],
            &["refs/heads/master"],
            &["refs/tags/v1"],
        ] {
            let response = send(&octo, push(refs, "report-status side-band-64k")).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = response.bytes().await.unwrap();
            let mut report = b"\x01".to_vec();
            report.extend(pkt_line(b"unpack ok\n"));
            for reference in refs {
                report.extend(pkt_line(
                    format!("ng {reference} main push needs allow main pushes\n").as_bytes(),
                ));
            }
            report.extend(b"0000");
            let mut expected = pkt_line(&report);
            expected.extend(b"0000");
            assert_eq!(body.as_ref(), expected.as_slice(), "{refs:?}");
        }
        assert_eq!(pushed.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(
            asked
                .lock()
                .unwrap()
                .iter()
                .all(|(_, repo, access)| repo == "acme/library" && *access == GitAccess::Protected)
        );
    }

    /// Without a side band the report comes plain; without a report, as
    /// a 403 carrying the reason.
    #[tokio::test]
    async fn a_refusal_speaks_what_the_client_asked_for() {
        let (octo, _, _) = octo(false).await;
        let plain = send(&octo, push(&["refs/heads/main"], "report-status")).await;
        let mut expected = pkt_line(b"unpack ok\n");
        expected.extend(pkt_line(
            b"ng refs/heads/main main push needs allow main pushes\n",
        ));
        expected.extend(b"0000");
        assert_eq!(plain.bytes().await.unwrap().as_ref(), expected.as_slice());
        let bare = send(&octo, push(&["refs/heads/main"], "")).await;
        assert_eq!(bare.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            bare.text().await.unwrap(),
            "main push needs allow main pushes"
        );
    }

    /// Git itself, offered `report-status-v2` as GitHub offers it, prints
    /// the refusal's reason rather than an HTTP error.
    #[tokio::test]
    async fn git_prints_why_a_main_push_is_refused() {
        let (octo, _, pushed) = octo(false).await;
        fn git(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
            std::process::Command::new("git")
                .args(["-c", "user.name=rho", "-c", "user.email=rho@example.com"])
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .unwrap()
        }
        let work = tempfile::tempdir().unwrap();
        assert!(git(work.path(), &["init", "-q"]).status.success());
        assert!(
            git(
                work.path(),
                &["commit", "-q", "--allow-empty", "-m", "change"]
            )
            .status
            .success()
        );
        let url = format!("{octo}/git/acme/library.git");
        let push = tokio::task::spawn_blocking(move || {
            git(work.path(), &["push", &url, "HEAD:refs/heads/main"])
        })
        .await
        .unwrap();
        let stderr = String::from_utf8_lossy(&push.stderr);
        assert!(!push.status.success(), "{stderr}");
        assert!(
            stderr.contains("[remote rejected] HEAD -> main (main push needs allow main pushes)"),
            "{stderr}"
        );
        assert_eq!(pushed.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// Under a lease, `main` goes to GitHub with the pack.
    #[tokio::test]
    async fn a_protected_push_under_a_lease_goes_through() {
        let (octo, _, pushed) = octo(true).await;
        let response = send(&octo, push(&["refs/heads/main"], "report-status")).await;
        assert_eq!(response.text().await.unwrap(), "forwarded");
        assert_eq!(pushed.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// A ref that is neither a branch nor a tag never reaches GitHub, lease
    /// or not.
    #[tokio::test]
    async fn other_refs_are_refused_outright() {
        let (octo, _, pushed) = octo(true).await;
        let response = send(&octo, push(&["refs/notes/commits"], "report-status")).await;
        assert!(response.status().is_server_error());
        assert_eq!(pushed.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
