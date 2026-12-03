//! The chat part of the agent host ([`rho_chat::protocol`]): a session
//! carries the host's log from where a client holds it; what the user does
//! in the chat is a call on a stream of its own.

use std::sync::Arc;

use rho_agent::host::images;
use rho_agent::store::{Appended, MailRead as _};
use rho_agent_types::{ChatRecord, ChatSeq};
use rho_chat::protocol::{
    CanvasOf, ClientFrame, CreateLabel, MockEvent, Name, Open, Post, RemoveLabel, RenameLabel,
    Request, RetryStart, ServerFrame, StartThread, TagThread,
};
use rho_db::RhoDb;
use rho_rpc::protocol::{Answer, Call, write_frame};
use tokio::sync::{broadcast, mpsc};

use crate::Services;

/// How many events travel in one frame while a client is catching up, so
/// a cold copy goes in pages the connection can interleave.
const LOG_PAGE: usize = 512;
/// The most a page of events weighs, packed: a frame carries 64 MiB at
/// most, and a page of messages that each hold an image must still go as
/// one. One event alone is never more than a frame
/// (`rho_agent::host::images`), so a page always holds at least one.
const PAGE_BYTES: usize = 16 * 1024 * 1024;

/// Serves one chat stream, whichever kind its opening frame asked for.
pub(crate) async fn serve<R, W>(
    services: Arc<Services>,
    open: Open,
    reader: R,
    mut writer: W,
) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    match open {
        Open::Session => serve_session(services, reader, writer).await,
        Open::Request(request) => serve_call(&services, request, &mut writer).await,
    }
}

/// A client's session: `Hello`, then from its `Follow` on every event
/// past what it holds, as the log grows. The feed is subscribed before the
/// head is read, so nothing that lands between is lost; `since` drops what
/// the client has.
async fn serve_session<R, W>(
    services: Arc<Services>,
    mut reader: R,
    writer: W,
) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<ServerFrame>();
    let writer_task = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(frame) = outgoing_rx.recv().await {
            if write_frame(&mut writer, &frame).await.is_err() {
                break;
            }
        }
    });
    let feed = rho_agent::store::feed(&services.db);
    let head = services.db.read().mail_head();
    let _ = outgoing_tx.send(ServerFrame::Hello {
        head,
        host: services.endpoint,
        runtimes: rho_agent_types::RuntimeCatalogue::host(),
    });
    let (follow_tx, follow_rx) = mpsc::unbounded_channel();
    let follower = tokio::spawn(follow(
        Arc::clone(&services),
        outgoing_tx.clone(),
        feed,
        follow_rx,
    ));
    let result = loop {
        let frame =
            match rho_rpc::protocol::read_frame_optional::<_, ClientFrame>(&mut reader).await {
                Ok(Some(frame)) => frame,
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            };
        match frame {
            ClientFrame::Follow { since } => {
                let _ = follow_tx.send(since);
            }
        }
    };
    follower.abort();
    writer_task.abort();
    result
}

/// Sends the log past `since` as it lands. Records come from the store,
/// never from the feed: an append only says something landed, and a lagged
/// feed loses nothing.
async fn follow(
    services: Arc<Services>,
    outgoing_tx: mpsc::UnboundedSender<ServerFrame>,
    mut feed: broadcast::Receiver<Appended>,
    mut asks: mpsc::UnboundedReceiver<ChatSeq>,
) {
    let mut sent: Option<ChatSeq> = None;
    let mut work_changed = services.pool.watch_thread_work();
    let mut send_work = true;
    let mut last_work = None;
    loop {
        if let Some(sent) = sent.as_mut()
            && !send_from(&services.db, &outgoing_tx, sent).await
        {
            return;
        }
        if sent.is_some() && send_work {
            work_changed.borrow_and_update();
            let threads = services.pool.thread_work().await;
            if last_work.as_ref() != Some(&threads) {
                if outgoing_tx
                    .send(ServerFrame::Work {
                        threads: threads.clone(),
                    })
                    .is_err()
                {
                    return;
                }
                last_work = Some(threads);
            }
            send_work = false;
        }
        tokio::select! {
            changed = work_changed.changed() => {
                if changed.is_err() {
                    return;
                }
                send_work = true;
            }
            appended = feed.recv() => match appended {
                Ok(Appended::Mail(_) | Appended::WorksetDeleted(_)) | Err(broadcast::error::RecvError::Lagged(_)) => send_work = true,
                // Peer mail is the host's own; no client hears of it.
                Ok(Appended::Row { .. } | Appended::Peer(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            },
            ask = asks.recv() => match ask {
                None => return,
                Some(since) => sent = Some(since),
            },
        }
    }
}

/// Pages the log out from after `sent`, moving it as it goes. False when
/// the connection is gone.
async fn send_from(
    db: &RhoDb,
    outgoing_tx: &mpsc::UnboundedSender<ServerFrame>,
    sent: &mut ChatSeq,
) -> bool {
    loop {
        let records = page(db.read().mail_since(*sent, LOG_PAGE), PAGE_BYTES);
        let Some(last) = records.last() else {
            return true;
        };
        *sent = last.seq;
        if outgoing_tx.send(ServerFrame::Messages { records }).is_err() {
            return false;
        }
        // Catching up must never starve the connection's own traffic.
        tokio::task::yield_now().await;
    }
}

/// The first of `records` that weigh no more than `limit` packed, and at
/// least the first: the rest go in the next page.
fn page(mut records: Vec<ChatRecord>, limit: usize) -> Vec<ChatRecord> {
    let mut weight = 0;
    let fits = records
        .iter()
        .position(|record| {
            weight += senax_encoder::pack(record).map_or(usize::MAX, |packed| packed.len());
            weight > limit
        })
        .unwrap_or(records.len());
    records.truncate(fits.max(1));
    records
}

async fn respond<C, W, F>(
    writer: &mut W,
    call: C,
    handle: impl FnOnce(C) -> F,
) -> anyhow::Result<()>
where
    C: Call,
    W: tokio::io::AsyncWrite + Unpin,
    F: Future<Output = anyhow::Result<C::Reply>>,
{
    let reply = handle(call).await;
    write_frame(writer, &Answer::from(reply)).await
}

/// One chat request.
async fn serve_call<W>(
    services: &Arc<Services>,
    request: Request,
    writer: &mut W,
) -> anyhow::Result<()>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    match request {
        Request::StartThread(call) => {
            respond(writer, call, |mut start: StartThread| async move {
                images::prepare_content(&mut start.content).await?;
                let pool = services.pool.clone();
                // A start outlives the call that asked for it: a client
                // that goes away leaves the thread starting.
                tokio::spawn(async move { pool.start_thread(start).await }).await?
            })
            .await
        }
        Request::RetryStart(call) => {
            respond(writer, call, |mut retry: RetryStart| async move {
                images::prepare_content(&mut retry.content).await?;
                let pool = services.pool.clone();
                tokio::spawn(async move { pool.retry_start(retry).await }).await?
            })
            .await
        }
        Request::Post(call) => {
            respond(
                writer,
                call,
                |Post {
                     client_id,
                     parent,
                     settles,
                     labels,
                     mut content,
                 }| async move {
                    images::prepare_content(&mut content).await?;
                    services
                        .pool
                        .post_user(client_id, parent, settles, labels, content)
                        .await
                },
            )
            .await
        }
        Request::Name(call) => {
            respond(writer, call, |Name { thread, name }| async move {
                services.pool.name_user(thread, name).await
            })
            .await
        }
        Request::MockEvent(call) => {
            respond(writer, call, |event: MockEvent| async move {
                services.pool.mock_event(event).await
            })
            .await
        }
        Request::Canvas(call) => {
            respond(writer, call, |CanvasOf { thread }| async move {
                Ok(services.pool.canvas(thread))
            })
            .await
        }
        Request::TagThread(call) => {
            respond(writer, call, |TagThread { thread, labels }| async move {
                services.pool.tag_thread(thread, labels).await
            })
            .await
        }
        Request::RenameLabel(call) => {
            respond(writer, call, |RenameLabel { from, to }| async move {
                services.pool.rename_label(from, to).await
            })
            .await
        }
        Request::RemoveLabel(call) => {
            respond(writer, call, |RemoveLabel { name }| async move {
                services.pool.remove_label(name).await
            })
            .await
        }
        Request::CreateLabel(call) => {
            respond(writer, call, |CreateLabel { name, binding }| async move {
                services.pool.create_label(name, binding).await
            })
            .await
        }
    }
}

#[cfg(test)]
mod page_tests {
    use rho_agent_types::{ChatEvent, MessageId, UnixMs};

    use super::*;

    /// A thread renamed with `size` bytes of name, as the log's `seq`th
    /// event.
    fn named(seq: u64, size: usize) -> ChatRecord {
        ChatRecord {
            seq: ChatSeq(seq),
            at: UnixMs(0),
            event: ChatEvent::Named {
                thread: MessageId(ChatSeq(1)),
                name: "x".repeat(size),
            },
        }
    }

    fn seqs(records: &[ChatRecord]) -> Vec<u64> {
        records.iter().map(|record| record.seq.0).collect()
    }

    /// A page stops before the event that would take it over its weight,
    /// and holds the first event even when that alone is over it.
    #[test]
    fn a_page_stops_before_it_outweighs_its_limit() {
        let packed = |record: &ChatRecord| senax_encoder::pack(record).unwrap().len();
        let one = packed(&named(1, 1000));
        let records = || (1..=5).map(|seq| named(seq, 1000)).collect::<Vec<_>>();
        assert_eq!(
            seqs(&page(records(), 3 * one)),
            [1, 2, 3],
            "exactly three fit"
        );
        assert_eq!(seqs(&page(records(), 3 * one - 1)), [1, 2]);
        assert_eq!(seqs(&page(records(), 100 * one)), [1, 2, 3, 4, 5]);
        assert_eq!(seqs(&page(records(), 10)), [1], "one goes however heavy");
        assert!(page(Vec::new(), 10).is_empty());
    }
}
