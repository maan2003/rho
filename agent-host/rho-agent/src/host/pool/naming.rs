//! The host names each thread as it starts.
//!
//! A thread is what the GUI lists, so its name is what the user reads
//! first. Nothing names most of them: an agent rarely does, and the user
//! types a message, not a title. So when a thread starts, the host asks a
//! model for a name from the start of its opening words, without the
//! `:tokens` a user's opening leads with, and keeps it only if nothing
//! named the thread meanwhile. A name the user gives wins, before or after
//! ([ARCH-agent-host](../../../../specs/ARCH-agent-host.md)).
//!
//! The name comes from a fast model of a provider the host has a login
//! for, the thread's own agent's provider first: a host that cannot reach
//! one provider still names its threads with another.

use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use rho_agent_types::{Address, Message, MessageId, RuntimeKind, UnixMs, Voice};

use super::AgentPool;
use crate::db::AgentReadTxnExt as _;
use crate::inference::{InferenceModel, Provider};
use crate::store::{LabelRead as _, MailRead as _, MailWrite as _, StoreRead as _};

const INSTRUCTIONS: &str = "You name chat threads. The input is the opening message of a \
thread, cut short when it is long. Answer with a name for the thread: at most six words that \
say what it is about, in the language of the message. Plain words only, with no quotes, no \
trailing period and no markdown. Answer with the name alone.";

/// A model a name can come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NamingModel {
    Native(InferenceModel),
    Claude(rho_claude::Model),
}

/// The model a name comes from: a provider's fast one, as a name is worth
/// seconds, not a strong model's minutes; its default when it has no fast
/// tier.
fn fast_model(provider: Provider) -> NamingModel {
    match provider {
        Provider::Claude => NamingModel::Claude(rho_claude::Model::Haiku),
        Provider::Gpt => NamingModel::Native(InferenceModel::Terra),
        // No fast tier: the first Gemini in the runtime catalogue.
        Provider::Gemini => NamingModel::Native(InferenceModel::Hydrogen),
    }
}

/// The naming model for a thread whose own agent runs on `own`, on a host
/// with logins for `runnable`, in its order: `own` when the host has it,
/// else the first.
fn naming_model(own: Option<Provider>, runnable: &[Provider]) -> Option<NamingModel> {
    let provider = own
        .filter(|own| runnable.contains(own))
        .or_else(|| runnable.first().copied())?;
    Some(fast_model(provider))
}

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
        let (model, claude_account) = self.naming_model_for(thread)?;
        let model = model.ok_or_else(|| anyhow::anyhow!("the host has no model to name with"))?;
        let backend = self.inference.client();
        let instructions: Arc<str> = Arc::from(INSTRUCTIONS);
        let text = |input: String| -> BoxFuture<'_, anyhow::Result<String>> {
            match model {
                NamingModel::Native(model) => backend.text(model, instructions.clone(), input),
                NamingModel::Claude(model) => {
                    let account = &claude_account;
                    Box::pin(async move {
                        rho_claude::text(account, model, INSTRUCTIONS, input)
                            .await
                            .map_err(claude_failure)
                    })
                }
            }
        };
        let name = ask_name(&text, input, &RETRIES).await?;
        let mut write = self.db.write().await;
        if write.name_unnamed(UnixMs::now(), thread, name)? {
            write.commit();
        }
        Ok(())
    }
}

impl AgentPool {
    /// The model to name `thread` with, if the host has one, and the
    /// directory of the Claude account a Claude model answers on.
    fn naming_model_for(
        &self,
        thread: MessageId,
    ) -> anyhow::Result<(Option<NamingModel>, camino::Utf8PathBuf)> {
        let read = self.db.read();
        let account = read.claude_account();
        let model = naming_model(own_provider(&read, thread), &self.runnable(&account));
        Ok((model, self.claude.account_dir(&account)?))
    }

    /// The providers this host has a login for, in the runtime catalogue's
    /// order, with Claude's through the Claude `account` agents run on.
    fn runnable(&self, account: &str) -> Vec<Provider> {
        let native = self.inference.providers();
        [Provider::Claude, Provider::Gpt, Provider::Gemini]
            .into_iter()
            .filter(|provider| match provider {
                Provider::Claude => self.claude.logged_in(account),
                _ => native.contains(provider),
            })
            .collect()
    }
}

/// The provider of `thread`'s own agent: the first agent in it, else the
/// agent that opened it, else the one its start asks for.
fn own_provider(read: &rho_db::ReadTxn, thread: MessageId) -> Option<Provider> {
    let opener = match read.message(thread)?.from {
        Address::Agent(agent) => Some(agent),
        _ => None,
    };
    if let Some(head) = read
        .members_under(Some(thread))
        .into_iter()
        .chain(opener)
        .find_map(|agent| read.agent(agent))
    {
        return Some(head.spec.runtime.provider());
    }
    let runtime = read.start_directives(thread)?.model.unwrap_or_default();
    match runtime.kind() {
        RuntimeKind::Claude => Some(Provider::Claude),
        RuntimeKind::Rho => InferenceModel::named(runtime.model()).map(InferenceModel::provider),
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

/// A name for the thread `input` opens, as `text` answers it, tried again
/// after each pause in `retries` while the failure is one worth trying
/// again.
async fn ask_name<'a>(
    text: &'a (dyn Fn(String) -> BoxFuture<'a, anyhow::Result<String>> + Sync),
    input: String,
    retries: &[Duration],
) -> anyhow::Result<String> {
    let mut pauses = retries.iter();
    loop {
        let answer = tokio::time::timeout(TIMEOUT, text(input.clone()))
            .await
            .unwrap_or_else(|_| {
                Err(
                    crate::inference::Retryable(format!("no answer in {}s", TIMEOUT.as_secs()))
                        .into(),
                )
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

/// A failure of Claude Code to name a thread, as worth trying again:
/// Claude Code says no more than that it failed, after its own retries,
/// and a refusal no retry mends, a lost login, is ruled out before asking
/// (`AgentPool::runnable`). The pauses bound how often it is asked.
fn claude_failure(error: anyhow::Error) -> anyhow::Error {
    crate::inference::Retryable(format!("Claude Code: {error:#}")).into()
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

    /// The thread's own agent's provider names it when the host has a
    /// login for it; else the host's first, each by its fast model, or its
    /// default when it has none.
    #[test]
    fn a_name_comes_from_a_provider_the_host_runs_its_own_first() {
        use Provider::{Claude, Gemini, Gpt};
        let haiku = NamingModel::Claude(rho_claude::Model::Haiku);
        let terra = NamingModel::Native(InferenceModel::Terra);
        assert_eq!(naming_model(Some(Gpt), &[Claude, Gpt]), Some(terra));
        assert_eq!(naming_model(Some(Claude), &[Claude, Gpt]), Some(haiku));
        assert_eq!(naming_model(Some(Gemini), &[Gpt, Claude]), Some(terra));
        assert_eq!(naming_model(None, &[Claude, Gpt]), Some(haiku));
        assert_eq!(
            naming_model(Some(Gemini), &[Gemini]),
            Some(NamingModel::Native(InferenceModel::Hydrogen))
        );
        assert_eq!(naming_model(Some(Gpt), &[]), None);
    }

    /// A host whose one login is Claude's names with Haiku, a thread that
    /// starts a GPT agent as well, and names nothing before that login.
    #[tokio::test]
    async fn a_host_with_only_claude_names_with_claudes_fast_model() {
        use crate::store::LabelWrite as _;
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::RhoDb::open(dir.path().join("db"));
        let pool = super::super::tests::open_pool(dir.path(), db.clone()).await;
        let words = super::super::tests::user_words;
        let mut write = db.write().await;
        let on_gpt = write.post(UnixMs(1), None, words("fix it"), None).unwrap();
        write.record_start(
            on_gpt,
            &rho_agent_types::Directives {
                model: Some(rho_agent_types::RuntimeLabel::parse("sol-high").unwrap()),
                ..Default::default()
            },
        );
        let on_default = write
            .post(UnixMs(2), None, words("and this"), None)
            .unwrap();
        write.record_start(on_default, &Default::default());
        write.commit();

        let (model, account) = pool.naming_model_for(on_gpt).unwrap();
        assert_eq!(model, None, "no login, no name");
        std::fs::write(account.join(".credentials.json"), "{}").unwrap();
        for thread in [on_gpt, on_default] {
            assert_eq!(
                pool.naming_model_for(thread).unwrap().0,
                Some(NamingModel::Claude(rho_claude::Model::Haiku))
            );
        }
    }

    /// The model reads a thread's opening, the user's leading `:tokens`
    /// off, and at most `INPUT_CHARS` of it; a reply, a word to an agent
    /// or an opening of tokens alone names nothing.
    #[test]
    fn the_model_reads_the_start_of_the_opening_after_its_tokens() {
        let user = |parent, text: &str| message(Address::User, parent, Voice::Message, text);
        assert_eq!(
            opening_input(&user(None, ":rho :repo org/tide fix the :flaky clock")).as_deref(),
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
        asked: Mutex<Vec<String>>,
    }

    impl Scripted {
        fn text(&self, input: String) -> BoxFuture<'_, anyhow::Result<String>> {
            self.asked.lock().unwrap().push(input);
            let failure = self.failures.lock().unwrap().pop();
            Box::pin(async move {
                match failure {
                    Some(error) => Err(error),
                    None => Ok("\"Flaky clock fix.\"".to_owned()),
                }
            })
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
            ask_name(&|input| model.text(input), "fix it".into(), &pauses)
                .await
                .unwrap(),
            "Flaky clock fix"
        );
        assert_eq!(started.elapsed(), Duration::from_secs(12));
        assert_eq!(*model.asked.lock().unwrap(), vec!["fix it".to_owned(); 3]);

        let model = scripted(vec![retryable("503"), retryable("503"), retryable("503")]);
        let error = ask_name(&|input| model.text(input), "fix it".into(), &pauses)
            .await
            .unwrap_err();
        assert!(crate::inference::is_retryable(&error));
        assert_eq!(model.asked.lock().unwrap().len(), 3, "once and two more");

        let model = scripted(vec![anyhow::anyhow!("401 key refused")]);
        assert!(
            ask_name(&|input| model.text(input), "fix it".into(), &pauses)
                .await
                .is_err()
        );
        assert_eq!(model.asked.lock().unwrap().len(), 1, "a refusal is final");
    }

    /// Claude Code failing to answer, as when it exits or its API is
    /// overloaded, is tried again like a native model's transient failure.
    #[tokio::test(start_paused = true)]
    async fn a_claude_failure_is_tried_again() {
        let model = scripted(vec![claude_failure(anyhow::anyhow!(
            "Claude Code exited with exit status: 1 and no result"
        ))]);
        assert_eq!(
            ask_name(
                &|input| model.text(input),
                "fix it".into(),
                &[Duration::from_secs(2)]
            )
            .await
            .unwrap(),
            "Flaky clock fix"
        );
        assert_eq!(model.asked.lock().unwrap().len(), 2);
    }

    /// A model that never answers is a failure worth trying again.
    #[tokio::test(start_paused = true)]
    async fn a_model_that_does_not_answer_is_tried_again() {
        struct Silent(Mutex<usize>);
        impl Silent {
            fn text(&self) -> BoxFuture<'_, anyhow::Result<String>> {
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
        }
        let model = Silent(Mutex::new(0));
        let name = ask_name(&|_| model.text(), "x".into(), &[Duration::from_secs(1)])
            .await
            .unwrap();
        assert_eq!(name, "Named");
        assert_eq!(*model.0.lock().unwrap(), 2);
    }
}
