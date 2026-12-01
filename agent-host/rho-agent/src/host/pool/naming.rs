//! The host names each thread as it starts.
//!
//! A thread is what the GUI lists, so its name is what the user reads
//! first. Nothing names most of them: an agent rarely does, and the user
//! types a message, not a title. So when a thread starts, the host asks a
//! model for a name from the start of its opening words, without the
//! `:tokens` a user's opening leads with, and keeps it only if nothing
//! named the thread meanwhile. A name the user gives wins, before or after
//! ([ARCH-agent-host](../../../../specs/ARCH-agent-host.md)).

use std::sync::Arc;
use std::time::Duration;

use rho_agent_types::{Address, Message, MessageId, UnixMs, Voice};

use super::AgentPool;
use crate::inference::{Backend, InferenceModel};
use crate::store::{MailRead as _, MailWrite as _};

const INSTRUCTIONS: &str = "You name chat threads. The input is the opening message of a \
thread, cut short when it is long. Answer with a name for the thread: at most six words that \
say what it is about, in the language of the message. Plain words only, with no quotes, no \
trailing period and no markdown. Answer with the name alone.";

/// The model a name comes from: a fast one, as a name is worth seconds,
/// not a strong model's minutes.
const MODEL: InferenceModel = InferenceModel::Terra;

/// How much of the opening the model reads, in chars: what a thread is
/// about is said at its start, and a pasted log after it says nothing more.
const INPUT_CHARS: usize = 2000;

/// A model that does not answer in this long is tried again.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The pause before each try after the first, when the one before failed
/// in a way worth trying again: a timeout, a dropped connection, a busy
/// provider.
const RETRIES: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(30),
];

/// Longer than this is not a name. The model is asked for six words; the
/// bound is against one that answers with a paragraph.
const MAX_CHARS: usize = 80;

impl AgentPool {
    /// `thread` was just started: when nothing has named it, start naming
    /// it from its opening words.
    pub(super) fn consider_naming(self: &Arc<Self>, thread: MessageId) {
        let read = self.db.read();
        if read.is_named(thread) {
            return;
        }
        let Some(input) = read.message(thread).as_ref().and_then(opening_input) else {
            return;
        };
        drop(read);
        let pool = self.clone();
        tokio::spawn(async move {
            if let Err(error) = pool.name_thread(thread, input).await {
                eprintln!("rho-agent: naming #{}: {error:#}", thread.0.0);
            }
        });
    }

    async fn name_thread(&self, thread: MessageId, input: String) -> anyhow::Result<()> {
        let name = ask_name(&*self.inference.client(), input, &RETRIES).await?;
        let mut write = self.db.write().await;
        if write.name_unnamed(UnixMs::now(), thread, name)? {
            write.commit();
        }
        Ok(())
    }
}

/// What the model reads of a thread's opening `message`, if it is one: a
/// root message to the user, with words beside its `:tokens`.
fn opening_input(message: &Message) -> Option<String> {
    if message.parent.is_some() || message.voice != Voice::Message {
        return None;
    }
    let text = message.text();
    // Only the user's words carry tokens that act.
    let about = match message.from {
        Address::User => rho_tokens::subject(&text),
        _ => text.trim(),
    };
    let input: String = about.chars().take(INPUT_CHARS).collect();
    (!input.trim().is_empty()).then_some(input)
}

/// A name for the thread `input` opens, tried again after each pause in
/// `retries` while the failure is one worth trying again.
async fn ask_name(
    model: &dyn Backend,
    input: String,
    retries: &[Duration],
) -> anyhow::Result<String> {
    let mut pauses = retries.iter();
    loop {
        let answer = tokio::time::timeout(
            TIMEOUT,
            model.text(MODEL, Arc::from(INSTRUCTIONS), input.clone()),
        )
        .await
        .unwrap_or_else(|_| {
            Err(crate::inference::Retryable(format!("no answer in {}s", TIMEOUT.as_secs())).into())
        });
        let error = match answer {
            Ok(answer) => {
                return thread_name(&answer)
                    .ok_or_else(|| anyhow::anyhow!("the answer is not a name: {answer:?}"));
            }
            Err(error) => error,
        };
        match pauses.next() {
            Some(pause) if crate::inference::is_retryable(&error) => {
                tokio::time::sleep(*pause).await
            }
            _ => return Err(error),
        }
    }
}

/// The name in a model's answer: its first line, without the quotes and
/// the period a model adds despite instructions. `None` for an answer that
/// is not a short line.
fn thread_name(answer: &str) -> Option<String> {
    let line = answer
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let line = line
        .trim_matches(|c: char| c == '"' || c == '\'' || c == '`' || c == '*' || c == '#')
        .trim()
        .trim_end_matches('.')
        .trim();
    let name = line.split_whitespace().collect::<Vec<_>>().join(" ");
    (!name.is_empty() && name.chars().count() <= MAX_CHARS).then_some(name)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use futures::future::BoxFuture;
    use rho_agent_types::{AgentId, ChatRecord, ChatSeq, ContentPart};

    use super::*;

    #[test]
    fn a_name_is_the_answers_first_line_bare() {
        assert_eq!(
            thread_name("\n  \"Fixing the  flaky test.\"  \nMore words\n"),
            Some("Fixing the flaky test".to_owned())
        );
        assert_eq!(
            thread_name("**Deploy plan**"),
            Some("Deploy plan".to_owned())
        );
        assert_eq!(thread_name("   \n\n"), None);
        assert_eq!(thread_name(&"word ".repeat(30)), None);
    }

    fn message(from: Address, parent: Option<u64>, voice: Voice, text: &str) -> Message {
        let mut message = Message::from_record(&ChatRecord {
            seq: ChatSeq(7),
            at: UnixMs(1),
            event: rho_agent_types::ChatEvent::Posted {
                parent: parent.map(|seq| MessageId(ChatSeq(seq))),
                retry_of: None,
                thread_reply: None,
                from,
                voice,
                content: vec![ContentPart::Text { text: text.into() }],
            },
        })
        .unwrap();
        message.parent = parent.map(|seq| MessageId(ChatSeq(seq)));
        message
    }

    /// The model reads a thread's opening, the user's leading `:tokens`
    /// off, and at most `INPUT_CHARS` of it; a reply, a word to an agent
    /// or an opening of tokens alone names nothing.
    #[test]
    fn the_model_reads_the_start_of_the_opening_after_its_tokens() {
        let user = |parent, text: &str| message(Address::User, parent, Voice::Message, text);
        assert_eq!(
            opening_input(&user(None, ":rho :repo tide fix the :flaky clock")).as_deref(),
            Some("fix the :flaky clock")
        );
        let long = format!(":rho {}", "é".repeat(INPUT_CHARS + 10));
        assert_eq!(
            opening_input(&user(None, &long)),
            Some("é".repeat(INPUT_CHARS))
        );
        assert_eq!(opening_input(&user(Some(3), "a reply")), None);
        assert_eq!(opening_input(&user(None, ":rho :model sol-high")), None);
        let agent = AgentId::from_counter(1, &rho_agent_types::AgentIdDomain(0)).unwrap();
        // An agent's words carry no tokens that act: they are all read.
        assert_eq!(
            opening_input(&message(
                Address::Agent(agent),
                None,
                Voice::Message,
                ":note the deploy"
            ))
            .as_deref(),
            Some(":note the deploy")
        );
        assert_eq!(
            opening_input(&message(
                Address::Agent(agent),
                None,
                Voice::ToAgent(agent),
                "psst"
            )),
            None
        );
    }

    /// A model that fails as its script says, then answers.
    struct Scripted {
        failures: Mutex<Vec<anyhow::Error>>,
        asked: Mutex<Vec<(InferenceModel, String)>>,
    }

    impl Backend for Scripted {
        fn session(
            &self,
            _: crate::inference::InferenceProfile,
            _: InferenceModel,
        ) -> crate::inference::InferenceSession {
            unreachable!("naming asks for text alone")
        }
        fn text(
            &self,
            model: InferenceModel,
            _: Arc<str>,
            input: String,
        ) -> BoxFuture<'_, anyhow::Result<String>> {
            self.asked.lock().unwrap().push((model, input));
            let failure = self.failures.lock().unwrap().pop();
            Box::pin(async move {
                match failure {
                    Some(error) => Err(error),
                    None => Ok("\"Flaky clock fix.\"".to_owned()),
                }
            })
        }
        fn web_credentials(&self) -> BoxFuture<'_, anyhow::Result<rho_web_search::Credentials>> {
            unreachable!("naming needs no credentials")
        }
    }

    fn scripted(failures: Vec<anyhow::Error>) -> Scripted {
        Scripted {
            failures: Mutex::new(failures.into_iter().rev().collect()),
            asked: Mutex::default(),
        }
    }

    fn retryable(said: &str) -> anyhow::Error {
        crate::inference::Retryable(said.into()).into()
    }

    /// A failure worth trying again is tried again after each pause, on
    /// the naming model; one that is not, or one past the last pause, ends
    /// naming.
    #[tokio::test(start_paused = true)]
    async fn naming_tries_transient_failures_again_and_gives_up_on_others() {
        let pauses = [Duration::from_secs(2), Duration::from_secs(10)];
        let model = scripted(vec![retryable("503"), retryable("reset")]);
        let started = tokio::time::Instant::now();
        assert_eq!(
            ask_name(&model, "fix it".into(), &pauses).await.unwrap(),
            "Flaky clock fix"
        );
        assert_eq!(started.elapsed(), Duration::from_secs(12));
        assert_eq!(
            *model.asked.lock().unwrap(),
            vec![(MODEL, "fix it".to_owned()); 3]
        );

        let model = scripted(vec![retryable("503"), retryable("503"), retryable("503")]);
        let error = ask_name(&model, "fix it".into(), &pauses)
            .await
            .unwrap_err();
        assert!(crate::inference::is_retryable(&error));
        assert_eq!(model.asked.lock().unwrap().len(), 3, "once and two more");

        let model = scripted(vec![anyhow::anyhow!("401 key refused")]);
        assert!(ask_name(&model, "fix it".into(), &pauses).await.is_err());
        assert_eq!(model.asked.lock().unwrap().len(), 1, "a refusal is final");
    }

    /// A model that never answers is a failure worth trying again.
    #[tokio::test(start_paused = true)]
    async fn a_model_that_does_not_answer_is_tried_again() {
        struct Silent(Mutex<usize>);
        impl Backend for Silent {
            fn session(
                &self,
                _: crate::inference::InferenceProfile,
                _: InferenceModel,
            ) -> crate::inference::InferenceSession {
                unreachable!()
            }
            fn text(
                &self,
                _: InferenceModel,
                _: Arc<str>,
                _: String,
            ) -> BoxFuture<'_, anyhow::Result<String>> {
                let mut asked = self.0.lock().unwrap();
                *asked += 1;
                let first = *asked == 1;
                Box::pin(async move {
                    if first {
                        std::future::pending::<()>().await;
                    }
                    Ok("Named".to_owned())
                })
            }
            fn web_credentials(
                &self,
            ) -> BoxFuture<'_, anyhow::Result<rho_web_search::Credentials>> {
                unreachable!()
            }
        }
        let model = Silent(Mutex::new(0));
        let name = ask_name(&model, "x".into(), &[Duration::from_secs(1)])
            .await
            .unwrap();
        assert_eq!(name, "Named");
        assert_eq!(*model.0.lock().unwrap(), 2);
    }
}
