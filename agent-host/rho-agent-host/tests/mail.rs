//! Drive the real agent host, a real worker and the local chat protocol.
//! Only the inference provider and account are fake.
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::Context as _;
use rho_agent_types::{
    Address, AgentId, ChatEvent, ChatRecord, ContentPart, Directives, LabelBinding, LabelName,
    MessageId, Role, RuntimeLabel, Stop, Voice, WorksetKind, Wpos,
};
use rho_agents_client::protocol::worksets;
use rho_agents_client::protocol::worksets::{
    AgentLog, CreateWorkset, Eval, EvalResult, LogEvent, RestartWorkset, RewindAgent, StopAgent,
};
use rho_chat::protocol::{
    CanvasOf, ClientFrame, CreateLabel, Open, Post, RemoveLabel, RenameLabel, RetryStart,
    ServerFrame, StartThread, Started, TagThread,
};
use rho_chat::{HostChat, cards};
use rho_rpc::protocol::client::{call, connect};
use rho_rpc::protocol::{RuntimePaths, read_frame, write_frame, write_open};

// The test doubles as the worker under this name, so the agent runs the
// same build's worker protocol without a prebuilt binary in target/debug.
const WORKER: &str = "rho-agent-worker";

#[global_allocator]
static ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

struct Host(Child);

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn main() -> anyhow::Result<()> {
    // `worker_main` creates its own runtime and must run before this one.
    if std::env::args_os()
        .next()
        .is_some_and(|program| Path::new(&program).ends_with(WORKER))
    {
        return rho_inference::worker_main();
    }
    // Expose the single case to nextest, like terminal_stream.
    if std::env::args().any(|arg| arg == "--list") {
        if !std::env::args().any(|arg| arg == "--ignored") {
            println!("e2e: test");
        }
        return Ok(());
    }
    tokio::runtime::Runtime::new()?.block_on(async {
        with_host(rho_fake_model::Scenario::RealToolRounds, false).await?;
        with_host(rho_fake_model::Scenario::MailChain, false).await?;
        with_host(rho_fake_model::Scenario::RealToolRounds, true).await
    })
}

async fn with_host(scenario: rho_fake_model::Scenario, starts: bool) -> anyhow::Result<()> {
    let rig = tempfile::tempdir()?;
    let root = rig.path();
    let paths = RuntimePaths::new(Some(root.join("run")))?;
    let auth = root.join("rho/auth.d");
    std::fs::create_dir_all(&auth)?;
    std::fs::write(
        auth.join("default.json"),
        serde_json::to_vec(&serde_json::json!({
            "access_token": "rho-chat-test",
            "expires_at_ms": u64::MAX,
            "account_id": "rho-chat-test",
            "client_secret": vec![0u8; 32],
        }))?,
    )?;
    let mut config = rho_fake_model::FakeModelConfig::seeded(51);
    config.scenario = scenario;
    config.real_tool_rounds = 1;
    config.distribution.rate_limit_bps = 0;
    config.distribution.usage_limit_bps = 0;
    config.distribution.overload_bps = 0;
    config.distribution.disconnect_bps = 0;
    let model = rho_fake_model::FakeModel::start(config).await?;
    if starts {
        let policy = root.join("config/rho");
        std::fs::create_dir_all(&policy)?;
        std::fs::write(
            policy.join("init.py"),
            r#"
from rho.default import new_agent as default_new_agent

def new_agent(*, runtime, **kwargs):
    if runtime["kind"] == "claude":
        runtime = {"kind": "native", "model": "sol", "effort": "medium"}
    return default_new_agent(runtime=runtime, **kwargs)
"#,
        )?;
    }
    let host_binary = Path::new(env!("CARGO_BIN_EXE_rho-agent-host"));
    let worker = root.join(WORKER);
    std::os::unix::fs::symlink(std::env::current_exe()?, &worker)?;
    let mut host = Host(
        Command::new(host_binary)
            .arg("--runtime-dir")
            .arg(paths.directory())
            .arg("--claude-config-dir")
            .arg(root.join("claude"))
            .args(["--openai-base-url", &model.openai_base_url()])
            .env("RHO_AGENT_WORKER", worker)
            .env("XDG_STATE_HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("SHELL", "bash")
            .stdout(Stdio::null())
            .spawn()?,
    );
    let result = tokio::time::timeout(Duration::from_secs(55), async {
        if starts {
            let _ready = connect_chat(&paths).await?;
            run_starts(&paths, root).await.context("thread starts")
        } else if scenario == rho_fake_model::Scenario::MailChain {
            run_peer_chain(&paths, root).await
        } else {
            let mail = run(&paths, root).await?;
            let live = run_live_ask(&paths, root).await?;
            let recovery = run_startup_failure(&paths, root).await?;
            let wakes = run_reply_wakes(&paths, root).await?;
            anyhow::Ok(format!("{mail}\n{live}\n{recovery}\n{wakes}"))
        }
    })
    .await
    .with_context(|| format!("{} session did not finish", scenario.as_str()))??;
    assert!(
        model.metrics().requests >= 2,
        "the model must see both the brief and real tool output"
    );
    println!("{result}");
    if let Some(pid) = rustix::process::Pid::from_raw(host.0.id() as i32) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    let _ = host.0.wait();
    Ok(())
}

async fn run_starts(paths: &RuntimePaths, root: &Path) -> anyhow::Result<String> {
    let corrected = root.join("corrected-directory");
    std::fs::create_dir(&corrected)?;
    // Two repositories called `tide` under different owners, and one whose
    // basename is a directive's.
    let make_repo = |path: &Path, marker: &str| -> anyhow::Result<url::Url> {
        std::fs::create_dir_all(path)?;
        let git = |args: &[&str]| -> anyhow::Result<()> {
            let ran = Command::new("git").current_dir(path).args(args).output()?;
            anyhow::ensure!(
                ran.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&ran.stderr)
            );
            Ok(())
        };
        git(&["init", "-b", "main"])?;
        std::fs::write(path.join("fixture-name"), marker)?;
        git(&["add", "fixture-name"])?;
        git(&[
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "user.name=Fixture",
            "commit",
            "-m",
            "test checkout",
        ])?;
        Ok(url::Url::from_file_path(path).unwrap())
    };
    let tide = make_repo(&root.join("org/tide"), "org-tide")?;
    let other_tide = make_repo(&root.join("other-org/tide"), "other-org-tide")?;
    let reserved = make_repo(&root.join("org/repo"), "org-repo")?;

    let mut device = connect_chat(paths).await?;
    let ServerFrame::Hello { head, .. } = read_frame(&mut device).await? else {
        anyhow::bail!("no mail hello");
    };
    write_frame(&mut device, &ClientFrame::Follow { since: head }).await?;

    let text = |text: &str| vec![ContentPart::Text { text: text.into() }];
    let names = |names: &[&str]| -> Vec<LabelName> {
        names
            .iter()
            .map(|name| LabelName::parse(name).unwrap())
            .collect()
    };
    let start = |client_id, labels: &[&str], directives: Directives, words: &str| {
        let start = StartThread {
            client_id,
            labels: names(labels),
            directives,
            content: text(words),
            host_label: "lab".into(),
        };
        async move { call(paths, start).await }
    };
    let repo = |url: &url::Url| Directives {
        repo: Some(url.to_string()),
        ..Directives::default()
    };

    // `:repo` clones it into a fresh isolated agent and, once the clone
    // succeeded, keeps its basename as a label, which the thread carries.
    let registers = |label: &str| {
        let label = LabelName::parse(label).unwrap();
        move |row: &ChatRecord| matches!(&row.event, ChatEvent::Label { name, binding: Some(_) } if *name == label)
    };
    let first = start(901, &[], repo(&tide), "Audit the retries.").await?;
    wait_for_mail(&mut device, registers("tide")).await?;
    let first_agent = started_agent(paths, first.thread).await?;
    wait_for_delivery(paths, first_agent, first.thread).await?;
    // Sent again under the same client id, it is the same thread and no
    // second agent.
    assert_eq!(
        start(901, &[], repo(&tide), "Audit the retries.").await?,
        Started {
            thread: first.thread,
        }
    );
    // Another owner's `tide` takes `org/name`.
    let other = start(902, &[], repo(&other_tide), "Audit theirs.").await?;
    wait_for_mail(&mut device, registers("other-org/tide")).await?;
    // A reserved basename is never a label.
    let odd = start(903, &[], repo(&reserved), "Look at the odd one.").await?;
    wait_for_mail(&mut device, registers("org/repo")).await?;
    // `:tide` alone now clones it again.
    let again = start(904, &["tide", "flaky"], Directives::default(), "Again.").await?;
    let again_agent = started_agent(paths, again.thread).await?;
    assert_ne!(again_agent, first_agent);

    // A start the host cannot run is still a thread, with a stop in it.
    let missing = root.join("missing-place");
    let refused = start(
        905,
        &["flaky"],
        Directives {
            dir: Some(missing.to_str().unwrap().into()),
            ..Directives::default()
        },
        "Retry this work without losing the brief.",
    )
    .await?;
    let failure = wait_for_mail(&mut device, |row| {
        matches!(row.event, ChatEvent::Posted {
            from: Address::StartFailed, parent: Some(thread), ..
        } if thread == refused.thread)
    })
    .await?;
    let stop = rho_agent_types::Message::from_record(&failure).unwrap();
    let said = stop.text();
    assert!(
        said.starts_with(&format!(
            "failed · did not start · {} on lab: ",
            missing.display()
        )),
        "{said}"
    );
    assert!(said.ends_with(
        "enter on the opening words to correct :repo, :dir or :model and start again here"
    ));
    // The retry's `:dir` and `:model` win over the start's, and its labels
    // join the thread's; a new agent reads the brief, then the retry.
    let retry_call = || RetryStart {
        client_id: 906,
        failed_start: stop.id,
        labels: names(&["clock"]),
        directives: Directives {
            dir: Some(corrected.to_str().unwrap().into()),
            model: Some(RuntimeLabel::parse("sol-low").unwrap()),
            ..Directives::default()
        },
        content: text("Use the corrected place now."),
        host_label: "lab".into(),
    };
    let retry = call(paths, retry_call()).await?;
    let retry_agent = started_agent(paths, refused.thread).await?;
    wait_for_delivery(paths, retry_agent, retry).await?;
    assert_eq!(
        delivered(paths, retry_agent).await?[..2],
        [refused.thread, retry]
    );
    // The same retry sent again is the same attempt; another is refused,
    // as the thread's agent takes replies now.
    assert_eq!(call(paths, retry_call()).await?, retry);
    let late = RetryStart {
        client_id: 907,
        ..retry_call()
    };
    assert!(call(paths, late).await.is_err());

    // A reply's labels go on its thread; the user tags, renames and
    // removes labels.
    call(
        paths,
        Post {
            client_id: 908,
            parent: first.thread,
            settles: None,
            labels: names(&["flaky"]),
            content: text("This one is flaky too."),
        },
    )
    .await?;
    call(
        paths,
        TagThread {
            thread: odd.thread,
            labels: names(&["chores", "org/repo"]),
        },
    )
    .await?;
    call(
        paths,
        RenameLabel {
            from: names(&["tide"]).remove(0),
            to: names(&["tides"]).remove(0),
        },
    )
    .await?;
    assert!(
        call(
            paths,
            RenameLabel {
                from: names(&["flaky"]).remove(0),
                to: names(&["chores"]).remove(0),
            },
        )
        .await
        .is_err(),
        "a name another label has is refused"
    );
    call(
        paths,
        RemoveLabel {
            name: names(&["other-org/tide"]).remove(0),
        },
    )
    .await?;
    call(
        paths,
        CreateLabel {
            name: names(&["docs"]).remove(0),
            binding: LabelBinding::Dir("~/docs".into()),
        },
    )
    .await?;
    assert!(
        call(
            paths,
            CreateLabel {
                name: names(&["flaky"]).remove(0),
                binding: LabelBinding::Tag,
            },
        )
        .await
        .is_err(),
        "a name another label has is refused"
    );

    // A new device folds the same labels from the log.
    let chat = folded(paths).await?;
    let labels_of = |thread| chat.labels_of(thread).to_vec();
    assert_eq!(labels_of(first.thread), names(&["tides", "flaky"]));
    assert_eq!(labels_of(other.thread), names(&[]));
    assert_eq!(labels_of(odd.thread), names(&["chores", "org/repo"]));
    assert_eq!(labels_of(again.thread), names(&["tides", "flaky"]));
    assert_eq!(labels_of(refused.thread), names(&["flaky", "clock"]));
    assert_eq!(
        chat.binding(&names(&["tides"])[0]),
        Some(&LabelBinding::Repo(tide.to_string()))
    );
    assert_eq!(chat.binding(&names(&["tide"])[0]), None);
    assert_eq!(chat.binding(&names(&["other-org/tide"])[0]), None);
    assert_eq!(
        chat.binding(&names(&["docs"])[0]),
        Some(&LabelBinding::Dir("~/docs".into()))
    );

    let (worksets, agents) = directory(paths).await?;
    let entry = |id| agents.iter().find(|agent| agent.agent == id).unwrap();
    let kind = |id| {
        &worksets
            .iter()
            .find(|workset| workset.workset == entry(id).workset)
            .unwrap()
            .kind
    };
    for (agent, marker) in [(first_agent, "org-tide"), (again_agent, "org-tide")] {
        assert_eq!(kind(agent), &WorksetKind::Isolated);
        let checkout = call(
            paths,
            Eval {
                workset: entry(agent).workset,
                code: "from pathlib import Path\nprint(Path('/src/tide/fixture-name').read_text())"
                    .into(),
            },
        )
        .await?;
        assert_eq!(checkout.error, None);
        assert_eq!(checkout.output.trim(), marker);
    }
    assert_ne!(entry(first_agent).workset, entry(again_agent).workset);
    assert_eq!(
        kind(retry_agent),
        &WorksetKind::Host {
            cwd: corrected.to_str().unwrap().into()
        }
    );
    assert_eq!(entry(retry_agent).spec.runtime_label(), "sol-low");
    let starts = [
        first.thread,
        other.thread,
        odd.thread,
        again.thread,
        refused.thread,
    ];
    assert_eq!(
        agents
            .iter()
            .filter(|agent| {
                agent
                    .spec
                    .props
                    .get("origin")
                    .and_then(|origin| origin.strip_prefix("chat:"))
                    .and_then(|origin| origin.parse::<u64>().ok())
                    .is_some_and(|origin| starts.iter().any(|thread| thread.0.0 == origin))
            })
            .count(),
        5,
        "resent and refused starts create no extra agents"
    );

    // The session goes on to stream the workset it follows.
    let mut session = connect(paths).await?;
    write_open(&mut session, &worksets::Open::Session).await?;
    write_frame(
        &mut session,
        &worksets::ClientFrame::FollowWorksets {
            from: vec![(worksets[0].workset, Wpos::ZERO)],
        },
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let worksets::ServerFrame::Rows { .. } = read_frame(&mut session).await? {
                return anyhow::Ok(());
            }
        }
    })
    .await
    .context("the session streams the workset it follows")??;

    Ok(format!(
        "thread starts: :repo cloned and named tide, other-org/tide and org/repo; :tide cloned again; refused #{} retried in {}",
        refused.thread.0.0,
        corrected.display()
    ))
}

/// The chat as a new device folds it from the whole log.
async fn folded(paths: &RuntimePaths) -> anyhow::Result<HostChat> {
    let mut stream = connect_chat(paths).await?;
    let ServerFrame::Hello { head, .. } = read_frame(&mut stream).await? else {
        anyhow::bail!("no chat hello");
    };
    write_frame(
        &mut stream,
        &ClientFrame::Follow {
            since: rho_agent_types::ChatSeq::ZERO,
        },
    )
    .await?;
    let mut chat = HostChat::default();
    while chat.head < head {
        let ServerFrame::Messages { records } = read_frame(&mut stream).await? else {
            continue;
        };
        for record in &records {
            chat.tell(record);
        }
    }
    Ok(chat)
}

/// The host's worksets and agents, as its directory says them.
async fn directory(
    paths: &RuntimePaths,
) -> anyhow::Result<(Vec<worksets::WorksetEntry>, Vec<worksets::AgentEntry>)> {
    let mut directory = connect(paths).await?;
    write_open(&mut directory, &worksets::Open::Session).await?;
    loop {
        if let worksets::ServerFrame::Directory { worksets, agents } =
            read_frame(&mut directory).await?
        {
            return Ok((worksets, agents));
        }
    }
}

/// The messages `agent` was handed, in order.
async fn delivered(paths: &RuntimePaths, agent: AgentId) -> anyhow::Result<Vec<MessageId>> {
    let log = call(
        paths,
        AgentLog {
            agent,
            from: Wpos::ZERO,
        },
    )
    .await?;
    Ok(log
        .rows
        .into_iter()
        .filter_map(|(_, row)| match row {
            LogEvent::Request { inputs, .. } => Some(inputs),
            _ => None,
        })
        .flatten()
        .filter_map(|input| input.message)
        .collect())
}

async fn started_agent(paths: &RuntimePaths, thread: MessageId) -> anyhow::Result<AgentId> {
    // Each read is a different device cursor. Unlike a race with a single
    // consumed frame, it can observe joins already delivered in a batch.
    let mut stream = connect_chat(paths).await?;
    let _: ServerFrame = read_frame(&mut stream).await?;
    write_frame(
        &mut stream,
        &ClientFrame::Follow {
            since: rho_agent_types::ChatSeq::ZERO,
        },
    )
    .await?;
    let joined = wait_for_mail(
        &mut stream,
        |row| matches!(row.event, ChatEvent::Joined { thread: joined, .. } if joined == thread),
    )
    .await?;
    let ChatEvent::Joined { agent, .. } = joined.event else {
        unreachable!()
    };
    Ok(agent)
}

async fn wait_for_delivery(
    paths: &RuntimePaths,
    agent: AgentId,
    mail: MessageId,
) -> anyhow::Result<()> {
    loop {
        let log = call(
            paths,
            AgentLog {
                agent,
                from: Wpos::ZERO,
            },
        )
        .await?;
        if log.rows.iter().any(|(_, row)| matches!(row, LogEvent::Request { inputs, .. } if inputs.iter().any(|input| input.message == Some(mail)))) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn run_live_ask(paths: &RuntimePaths, root: &Path) -> anyhow::Result<String> {
    let mut stream = connect_chat(paths).await?;
    let ServerFrame::Hello { head, .. } = read_frame(&mut stream).await? else {
        anyhow::bail!("no mail hello");
    };
    write_frame(&mut stream, &ClientFrame::Follow { since: head }).await?;
    // A start refused before any agent existed leaves a thread nobody
    // reads yet, which the two agents below join.
    let thread = start_thread(
        paths,
        111,
        Directives {
            dir: Some(root.join("missing-place").to_str().unwrap().into()),
            ..Directives::default()
        },
        "Check the clock offsets.",
    )
    .await?;
    // Each in a directory of its own: the fake model counts its tool
    // rounds in a file in the working directory, and both agents work at
    // once when one reply wakes them.
    let make_agent = |name: &'static str| async move {
        let cwd = root.join(name);
        std::fs::create_dir_all(&cwd)?;
        let created = call(
            paths,
            CreateWorkset {
                kind: WorksetKind::Host {
                    cwd: cwd.to_str().unwrap().into(),
                },
                code:
                    r#"new_agent(runtime={"kind": "native", "model": "sol", "effort": "medium"})"#
                        .into(),
            },
        )
        .await?;
        let agent = created.result.agent.context("no agent")?;
        anyhow::Ok((agent, created.workset))
    };
    let (a, aw) = make_agent("a").await?;
    let (b, bw) = make_agent("b").await?;
    let eval = |workset, code| async move {
        let result = call(paths, Eval { workset, code }).await?;
        anyhow::ensure!(result.error.is_none(), "{:?}", result.error);
        Ok::<_, anyhow::Error>(result.output)
    };
    for (agent, workset) in [(a, aw), (b, bw)] {
        eval(
            workset,
            format!(
                "from rho import chat\nchat.join({}, {:?})",
                thread.0.0,
                agent.encoded()
            ),
        )
        .await?;
    }
    let chat = |workset, agent: AgentId, words: &str, kind: &str| {
        eval(
            workset,
            format!(
                "from rho.tools import Chat\nprint(int(Chat({:?}).send({:?}, {:?}, thread={})))",
                agent.encoded(),
                words,
                kind,
                thread.0.0
            ),
        )
    };
    for words in [
        "Examining both clocks.",
        "✨ Quick note: checking the edge conditions.",
    ] {
        let sent = chat(aw, a, words, "flash").await?;
        let flash_id = sent.trim().parse::<u64>()?;
        let posted = wait_for_mail(&mut stream, |row| row.seq.0 == flash_id).await?;
        let flash = rho_agent_types::Message::from_record(&posted).context("not a post")?;
        assert_eq!(flash.voice, Voice::Flash);
        assert_eq!(flash.parent, Some(thread));
        assert_eq!(flash.text(), words);
        assert!(!flash.pings_user());
    }
    let first = chat(aw, a, "Use polling for this check.", "message").await?;
    let first: u64 = first.trim().parse()?;
    let posted = wait_for_mail(&mut stream, |row| row.seq.0 == first).await?;
    let posted = rho_agent_types::Message::from_record(&posted).context("not a post")?;
    assert_eq!(posted.voice, Voice::Message);
    assert!(posted.pings_user());
    let independent = chat(bw, b, "Can I use clock B?", "message").await?;
    let id = MessageId(rho_agent_types::ChatSeq(independent.trim().parse()?));
    assert_ne!(first, id.0.0, "each agent owns its own message");
    let refused = chat(aw, a, "Can I use clock A?", "message")
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains(&format!("chat.edit({first}, text)")),
        "{refused:#}"
    );
    assert!(
        refused.to_string().contains("kind=\\\"flash\\\""),
        "{refused:#}"
    );
    let first_before = call(
        paths,
        Eval {
            workset: aw,
            code: format!("from rho import chat\nprint(chat.message({first})['text'])"),
        },
    )
    .await?;
    assert_eq!(first_before.output.trim(), "Use polling for this check.");
    let edit = |workset, agent: AgentId, message: u64, words: &str| {
        eval(
            workset,
            format!(
                "from rho.tools import Chat\nChat({:?}).edit({message}, {:?})",
                agent.encoded(),
                words
            ),
        )
    };
    // An agent updates its live message by editing it.
    for text in ["Use clock A for this check.", "Use clock A for both."] {
        edit(aw, a, first, text).await?;
        let row = wait_for_mail(&mut stream, |row| {
            matches!(row.event, ChatEvent::Revised { message, author, .. } if message.0.0 == first && author == a)
        }).await?;
        let ChatEvent::Revised { content, .. } = row.event else {
            unreachable!()
        };
        assert_eq!(content, [ContentPart::Text { text: text.into() }]);
    }
    // An agent puts a canvas beside the thread: the log says who drew
    // it, the host serves its latest source by thread, a source it
    // already holds logs nothing, and None takes it away.
    let canvas = |workset, agent: AgentId, source: &str| {
        eval(
            workset,
            format!(
                "from rho.tools import Chat\nChat({:?}).canvas({}, {source})",
                agent.encoded(),
                thread.0.0
            ),
        )
    };
    for source in ["export default <p>one</p>;", "export default <p>two</p>;"] {
        canvas(aw, a, &format!("{source:?}")).await?;
        let row = wait_for_mail(&mut stream, |row| {
            matches!(row.event, ChatEvent::Canvas { thread: on, agent: Some(by) } if on == thread && by == a)
        })
        .await?;
        let held = call(paths, CanvasOf { thread })
            .await?
            .context("no canvas")?;
        assert_eq!(
            (held.agent, held.version, held.source.as_str()),
            (a, row.seq, source)
        );
    }
    canvas(aw, a, &format!("{:?}", "export default <p>two</p>;")).await?;
    canvas(aw, a, "None").await?;
    let gone = wait_for_mail(
        &mut stream,
        |row| matches!(row.event, ChatEvent::Canvas { thread: on, .. } if on == thread),
    )
    .await?;
    assert_eq!(
        gone.event,
        ChatEvent::Canvas {
            thread,
            agent: None
        },
        "the same source again logs nothing"
    );
    assert_eq!(call(paths, CanvasOf { thread }).await?, None);
    let not_its_own = edit(aw, a, id.0.0, "Use clock A.").await.unwrap_err();
    assert!(
        not_its_own.to_string().contains("own words"),
        "{not_its_own:#}"
    );
    edit(bw, b, id.0.0, "Can I use a monotonic clock?").await?;
    let revision = wait_for_mail(&mut stream, |row|
        matches!(row.event, ChatEvent::Revised { message, author, .. } if message == id && author == b)
    ).await?;
    let ChatEvent::Revised { content, .. } = revision.event else {
        unreachable!()
    };
    assert_eq!(
        content,
        [ContentPart::Text {
            text: "Can I use a monotonic clock?".into()
        }]
    );
    // The second agent was a member of the same thread at the time of the
    // first ask. Neither workset is sent a wake for mail to the user.
    for agent in [a, b] {
        let log = call(
            paths,
            AgentLog {
                agent,
                from: Wpos(0),
            },
        )
        .await?;
        assert!(
            !log.rows
                .iter()
                .any(|(_, row)| matches!(row, LogEvent::Request { .. }))
        );
    }
    // The reply wakes both joined agents without naming a recipient. The
    // dealt version is metadata only, for settling and freezing one ask.
    let seen = rho_agent_types::MessageVersion {
        message: id,
        version: revision.seq,
    };
    let answer = call(
        paths,
        Post {
            client_id: 112,
            parent: thread,
            settles: Some(seen),
            labels: vec![],
            content: vec![ContentPart::Text {
                text: "Use clock B.".into(),
            }],
        },
    )
    .await?;
    let answer_post = wait_for_mail(&mut stream, |row| row.seq == answer.0).await?;
    let reply = rho_agent_types::Message::from_record(&answer_post).context("not a post")?;
    assert_eq!(reply.voice, Voice::Message);
    assert_eq!(reply.retry_of, None);
    assert_eq!(reply.thread_reply.unwrap().settles, Some(seen));
    for agent in [a, b] {
        wait_for_delivery(paths, agent, answer).await?;
    }
    // There is still no user answer tied to A's older words.
    edit(aw, a, first, "A was not settled.").await?;
    // The user's reply ends B's live message, so the message B's model
    // sends in answer is new, not a revision of the answered one.
    let row = wait_for_mail(&mut stream, |row| {
        row.seq > answer.0
            && matches!(row.event, ChatEvent::Posted { from: Address::Agent(from), .. } if from == b)
    })
    .await?;
    let fresh = rho_agent_types::Message::from_record(&row).context("not a post")?;
    assert_ne!(fresh.id, id);
    assert_eq!(fresh.parent, Some(thread));
    assert_eq!(fresh.voice, Voice::Message);
    assert!(fresh.pings_user());
    let frozen = edit(bw, b, id.0.0, "I will use clock B.")
        .await
        .unwrap_err();
    assert!(
        frozen.to_string().contains("already answered"),
        "{frozen:#}"
    );
    // An explicit stop leaves a status, not another mail.
    call(paths, StopAgent { agent: b }).await?;
    loop {
        match read_frame(&mut stream).await? {
            ServerFrame::Work { threads } if threads.contains(&(thread, rho_agent_types::ThreadWork::StoppedByYou)) => break,
            ServerFrame::Messages { records } => assert!(!records.into_iter().any(|row| {
                matches!(row.event, ChatEvent::Posted { from: Address::System { agent, .. }, .. } if agent == b)
            })),
            _ => {}
        }
    }
    Ok(format!(
        "two flashes did not ping or consume the live slot; repeat refused; edits kept the live slot; thread reply reached both workers, froze only the dealt version; new message #{}",
        id.0.0
    ))
}

async fn run(paths: &RuntimePaths, root: &Path) -> anyhow::Result<String> {
    let mut stream = connect_chat(paths).await?;
    let ServerFrame::Hello { head, .. } = read_frame(&mut stream).await? else {
        anyhow::bail!("no chat hello");
    };
    write_frame(&mut stream, &ClientFrame::Follow { since: head }).await?;
    // The thread starts its agent where it says, on a native runtime.
    let thread = start_thread(paths, 8, native_in(root), "Check the real mail path.").await?;
    let tide = LabelName::parse("tide").unwrap();
    call(
        paths,
        TagThread {
            thread,
            labels: vec![tide.clone()],
        },
    )
    .await?;
    assert_eq!(folded(paths).await?.labels_of(thread), [tide]);
    let agent = started_agent(paths, thread).await?;
    let workset = workset_of(paths, agent).await?;
    call(
        paths,
        worksets::TellAgent {
            agent,
            parent: Some(thread),
            text: "Please run the check.".into(),
        },
    )
    .await?;
    let origin_result = wait_for_mail(&mut stream, |row| matches!(&row.event,
        ChatEvent::Posted { parent: Some(parent), from: Address::Agent(from), voice: Voice::Message, .. }
        if *parent == thread && *from == agent
    )).await?;
    let tool_thread = post(paths, 90, thread, "Check the interface.").await?;
    let EvalResult { output, error, .. } = call(
        paths,
        Eval {
            workset,
            code: format!(
                r#"
import os
from rho.tools import Chat
chat = Chat("{}")
note = await chat.send("Use polling for this check.", "message", thread={})
assert isinstance(note, int)
chat.edit(note, "Use sockets for this check.")
hits = await chat.search("sockets", label="tide")
assert [row["message"] for row in hits] == [note]
assert not chat.search("sockets", label="other")
chat.delete(note)
assert not chat.search("sockets", label="tide")
print(f"worker:{{os.getpid()}} note:{{note}}")
"#,
                agent.encoded(),
                tool_thread.0.0,
            ),
        },
    )
    .await?;
    anyhow::ensure!(
        error.is_none(),
        "notebook calls failed: {error:?}\n{output}"
    );
    let marker = output.lines().last().context("no worker marker")?;
    let (worker, note) = marker
        .strip_prefix("worker:")
        .and_then(|text| text.split_once(" note:"))
        .context("invalid worker marker")?;
    let worker = rustix::process::Pid::from_raw(worker.parse()?).context("invalid worker pid")?;
    let note = MessageId(rho_agent_types::ChatSeq(note.parse()?));
    let mut edited = false;
    let mut deleted = false;
    while !(edited && deleted) {
        match read_frame(&mut stream).await? {
            ServerFrame::Work { .. } => {}
            ServerFrame::Messages { records } => {
                for row in records {
                    match row.event {
                        ChatEvent::Revised { message, .. } if message == note => edited = true,
                        ChatEvent::Deleted { message } if message == note => deleted = true,
                        _ => {}
                    }
                }
            }
            ServerFrame::Hello { .. } => {}
        }
    }
    rustix::process::kill_process(worker, rustix::process::Signal::KILL)?;
    let mut stop_mail = None;
    let stopped = loop {
        match read_frame(&mut stream).await? {
            ServerFrame::Messages { records } => {
                stop_mail = stop_mail.or_else(|| {
                    records.into_iter().find(|row| {
                        matches!(
                            row.event, ChatEvent::Posted {
                                voice: Voice::Message,
                                parent: Some(parent),
                                from: Address::System { agent: stopped, stop: Stop::Lost, .. },
                                ..
                            } if parent == thread && stopped == agent
                        )
                    })
                });
            }
            ServerFrame::Work { .. } => {}
            ServerFrame::Hello { .. } => {}
        }
        if let Some(mail) = stop_mail.take() {
            break mail;
        }
    };
    let stop = rho_agent_types::Message::from_record(&stopped).context("not a post")?;
    assert!(stop.pings_user());
    let text = stop.text();
    assert!(text.starts_with("lost · "), "{text}");
    assert!(text.contains("Last transcript lines:"), "{text}");

    // The user's reply goes to the thread, with no addressee, even though
    // the card was the agent's. Its settlement names the version the user
    // saw.
    let seen = rho_agent_types::MessageVersion {
        message: MessageId(origin_result.seq),
        version: origin_result.seq,
    };
    let answer = call(
        paths,
        Post {
            client_id: 10,
            parent: thread,
            settles: Some(seen),
            labels: vec![],
            content: vec![ContentPart::Text {
                text: "Thanks for checking.".into(),
            }],
        },
    )
    .await?;
    let received = wait_for_mail(&mut stream, |row| row.seq == answer.0).await?;
    let reply = rho_agent_types::Message::from_record(&received).context("not a post")?;
    assert_eq!((reply.parent, reply.retry_of), (Some(thread), None));
    assert_eq!(reply.voice, Voice::Message);
    assert_eq!(reply.thread_reply.unwrap().settles, Some(seen));
    Ok(format!(
        "mail wire: thread {}, fake model result #{}, edit/delete #{}, lost stop #{}, and thread-wide reply #{}",
        thread.0.0, origin_result.seq.0, note.0.0, stopped.seq.0, answer.0.0
    ))
}

async fn run_startup_failure(paths: &RuntimePaths, root: &Path) -> anyhow::Result<String> {
    // Break the fixture account after the host has bootstrapped it. This
    // fails before a provider request regardless of the machine's Claude
    // executable or namespace support.
    std::fs::write(
        root.join("claude-accounts/default/settings.json"),
        "{broken",
    )?;
    let mut stream = connect_chat(paths).await?;
    let ServerFrame::Hello { head, .. } = read_frame(&mut stream).await? else {
        anyhow::bail!("no mail hello");
    };
    write_frame(&mut stream, &ClientFrame::Follow { since: head }).await?;
    let thread = start_thread(
        paths,
        71,
        Directives {
            dir: Some(root.to_str().unwrap().into()),
            model: Some(RuntimeLabel::parse("opus-high").unwrap()),
            ..Directives::default()
        },
        "Check the failing clock test.",
    )
    .await?;
    let agent = started_agent(paths, thread).await?;
    let workset = workset_of(paths, agent).await?;
    let stop = wait_for_mail(&mut stream, |row| {
        matches!(row.event, ChatEvent::Posted {
            from: Address::System { agent: stopped, stop: Stop::Failed, .. },
            parent: Some(parent), ..
        } if parent == thread && stopped == agent)
    })
    .await?;
    let stop = rho_agent_types::Message::from_record(&stop).unwrap();
    let text = stop.text();
    assert!(
        text.contains("parse Claude settings ‹host path›:"),
        "{text}"
    );
    assert!(
        text.contains("Reply to retry, change its runtime, or start another agent."),
        "{text}"
    );
    assert!(!text.contains(root.to_str().unwrap()), "{text}");

    let mut replies = Vec::new();
    for (client_id, settles, text) in [
        (
            72,
            Some(rho_agent_types::MessageVersion {
                message: stop.id,
                version: stop.version().0,
            }),
            "Use a separate clock per test.",
        ),
        (73, None, "Keep the fix small."),
    ] {
        let reply = call(
            paths,
            Post {
                client_id,
                parent: thread,
                settles,
                labels: vec![],
                content: vec![ContentPart::Text { text: text.into() }],
            },
        )
        .await?;
        replies.push(reply);
        wait_for_mail(&mut stream, |row| {
            matches!(row.event, ChatEvent::Posted {
                from: Address::System { agent: stopped, stop: Stop::Failed, .. },
                parent: Some(parent), ..
            } if parent == thread && stopped == agent)
        })
        .await?;
    }

    // Replaying the same saved mail must not retry by itself.
    call(paths, RestartWorkset { agent }).await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let log_before_reply = call(
        paths,
        AgentLog {
            agent,
            from: Wpos::ZERO,
        },
    )
    .await?;
    assert_eq!(
        log_before_reply
            .rows
            .iter()
            .filter(|(_, row)| matches!(row, LogEvent::Stopped { .. }))
            .count(),
        3
    );

    let later = post(paths, 74, thread, "Actually check it twice.").await?;
    replies.push(later);
    wait_for_mail(&mut stream, |row| {
        matches!(row.event, ChatEvent::Posted {
            from: Address::System { agent: stopped, stop: Stop::Failed, .. },
            parent: Some(parent), ..
        } if parent == thread && stopped == agent)
    })
    .await?;
    let switched = call(
        paths,
        Eval {
            workset,
            code: format!(
                r#"rho.agent("{}").set_runtime({{"kind": "native", "model": "sol", "effort": "medium"}})"#,
                agent.encoded()
            ),
        },
    )
    .await?;
    anyhow::ensure!(
        switched.error.is_none(),
        "switch failed: {:?}",
        switched.error
    );

    let wanted = std::iter::once(thread).chain(replies).collect::<Vec<_>>();
    loop {
        let log = call(
            paths,
            AgentLog {
                agent,
                from: Wpos::ZERO,
            },
        )
        .await?;
        let failed = log
            .rows
            .iter()
            .filter(|(_, row)| matches!(row, LogEvent::Stopped { .. }))
            .count();
        assert_eq!(
            failed, 4,
            "each new reply, but no replay, should attempt another launch: {:?}",
            log.rows
        );
        let delivered = log
            .rows
            .iter()
            .filter_map(|(_, row)| match row {
                LogEvent::Request { inputs, .. } => Some(inputs),
                _ => None,
            })
            .flatten()
            .filter_map(|input| input.message)
            .collect::<Vec<_>>();
        if wanted.iter().all(|mail| delivered.contains(mail)) {
            assert_eq!(
                delivered, wanted,
                "the new runtime must read each saved mail exactly once in order"
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let refused = call(
        paths,
        Eval {
            workset,
            code: format!(
                r#"rho.agent("{}").set_runtime({{"kind": "claude", "model": "opus", "effort": "high"}})"#,
                agent.encoded()
            ),
        },
    )
    .await?;
    assert!(
        refused
            .raised()
            .is_some_and(|error| error.contains("never sent a request"))
    );
    Ok(format!(
        "failed launch #{}; three new replies retried, restart alone did not, and all mail reached native in order; later cross-kind switch refused",
        stop.id.0.0
    ))
}

/// A reply in its thread is all it takes to get a stopped, failed or lost
/// agent going again: the user never has to know which agent, or how it
/// ended. The fake model answers only the brief; it fails every later user
/// turn, which makes each wake also a real `failed` stop to reply to.
async fn run_reply_wakes(paths: &RuntimePaths, root: &Path) -> anyhow::Result<String> {
    let mut stream = connect_chat(paths).await?;
    let ServerFrame::Hello { head, .. } = read_frame(&mut stream).await? else {
        anyhow::bail!("no chat hello");
    };
    write_frame(&mut stream, &ClientFrame::Follow { since: head }).await?;
    let cwd = root.join("harbor");
    std::fs::create_dir_all(&cwd)?;
    let thread = start_thread(paths, 131, native_in(&cwd), "Keep the harbor clock honest.").await?;
    let agent = started_agent(paths, thread).await?;
    wait_for_mail(&mut stream, |row| {
        matches!(&row.event, ChatEvent::Posted {
            parent: Some(parent), from: Address::Agent(from), voice: Voice::Message, ..
        } if *parent == thread && *from == agent)
    })
    .await?;
    let stopped_after = |after: MessageId, stop: Stop| {
        move |row: &ChatRecord| {
            row.seq > after.0
                && matches!(&row.event, ChatEvent::Posted {
                    parent: Some(parent), from: Address::System { agent: stopped, stop: said, .. }, ..
                } if *parent == thread && *stopped == agent && *said == stop)
        }
    };

    // (a) Stopped by the user: a reply wakes the same agent with the reply.
    call(paths, StopAgent { agent }).await?;
    let after_stop = post(paths, 132, thread, "Carry on after the stop.").await?;
    wait_for_delivery(paths, agent, after_stop).await?;
    // The fake model refuses that turn, so the agent is now `failed`.
    wait_for_mail(&mut stream, stopped_after(after_stop, Stop::Failed)).await?;

    // (b) Failed: a reply retries it, with the reply.
    let after_failure = post(paths, 133, thread, "Try that again.").await?;
    wait_for_delivery(paths, agent, after_failure).await?;
    wait_for_mail(&mut stream, stopped_after(after_failure, Stop::Failed)).await?;

    // Lost: its process ended under it. A reply brings it back on a new one.
    let EvalResult { output, error, .. } = call(
        paths,
        Eval {
            workset: workset_of(paths, agent).await?,
            code: "import os\nprint(os.getpid())".into(),
        },
    )
    .await?;
    anyhow::ensure!(error.is_none(), "{error:?}");
    let worker = rustix::process::Pid::from_raw(output.trim().parse()?).context("no worker pid")?;
    rustix::process::kill_process(worker, rustix::process::Signal::KILL)?;
    wait_for_mail(&mut stream, stopped_after(after_failure, Stop::Lost)).await?;
    let after_loss = post(paths, 134, thread, "Carry on after the loss.").await?;
    wait_for_delivery(paths, agent, after_loss).await?;
    Ok(format!(
        "reply wakes: agent {agent:?} read #{} after a stop, #{} after a failure and #{} after a loss",
        after_stop.0.0, after_failure.0.0, after_loss.0.0
    ))
}

async fn run_peer_chain(paths: &RuntimePaths, root: &Path) -> anyhow::Result<String> {
    let mut stream = connect_chat(paths).await?;
    let ServerFrame::Hello { head, host, .. } = read_frame(&mut stream).await? else {
        anyhow::bail!("no mail hello");
    };
    write_frame(&mut stream, &ClientFrame::Follow { since: head }).await?;
    let work = start_thread(paths, 2, native_in(root), "MAIL-RIG-START").await?;
    let leader = started_agent(paths, work).await?;

    let mut history = HostChat::default();
    let ask = loop {
        if let ServerFrame::Messages { records } = read_frame(&mut stream).await? {
            let mut ask = None;
            for record in records {
                history.tell(&record);
                let Some(mail) = rho_agent_types::Message::from_record(&record) else {
                    continue;
                };
                // Agents' words to one another are the host's own.
                anyhow::ensure!(
                    !matches!(mail.voice, Voice::ToAgent(_))
                        && !mail.text().starts_with("MAIL-RIG-CHILD-BRIEF")
                        && !mail.text().starts_with("MAIL-RIG-PEER-RESULT"),
                    "peer mail reached the client: {mail:?}"
                );
                if mail.text() == "Can I use the test clock?" {
                    assert_eq!(mail.parent, Some(work));
                    assert_eq!(mail.from, Address::Agent(leader));
                    assert!(mail.pings_user());
                    ask = Some(mail.id);
                }
            }
            if let Some(ask) = ask {
                break ask;
            }
        }
    };
    let claims = cards::claims(
        &cards::Host {
            endpoint: host,
            chat: &history,
            name: "local",
            names: &rho_chat::names::LabelNames::default(),
        },
        &rho_dealer::Marks::default(),
        [],
    );
    assert_eq!(claims.len(), 1, "only the ask is a card: {claims:?}");

    let answer = call(
        paths,
        Post {
            client_id: 3,
            parent: work,
            settles: Some(rho_agent_types::MessageVersion {
                message: ask,
                version: ask.0,
            }),
            labels: vec![],
            content: vec![ContentPart::Text {
                text: "MAIL-RIG-USER-ANSWER".into(),
            }],
        },
    )
    .await?;
    let row = wait_for_mail(&mut stream, |row| row.seq == answer.0).await?;
    let answer_msg = rho_agent_types::Message::from_record(&row).unwrap();
    assert_eq!(
        (answer_msg.parent, answer_msg.retry_of, answer_msg.from),
        (Some(work), None, Address::User)
    );
    assert_eq!(
        answer_msg.thread_reply.unwrap().settles.unwrap().message,
        ask
    );

    // The child's answer reached the leader as tool input, framed and
    // headed with the thread the leader works in.
    let peer = peer_input(paths, leader, "MAIL-RIG-PEER-RESULT").await?;
    let peer_delay = carried_after(
        paths,
        leader,
        peer,
        Role::Tool,
        &format!("]\nMAIL-RIG-PEER-RESULT\n\n[#{} ", work.0.0),
    )
    .await?;
    let user_delay =
        carried_after(paths, leader, answer, Role::User, "MAIL-RIG-USER-ANSWER").await?;
    assert!(
        (14_950..18_000).contains(&peer_delay),
        "peer wake was {peer_delay}ms, not 15s"
    );
    assert!(
        (1_950..3_500).contains(&user_delay),
        "user wake was {user_delay}ms, not 2s"
    );
    // The request carrying the reply and the completion are separate rows.
    // Rewind only after the last response stopped.
    loop {
        let log = call(
            paths,
            AgentLog {
                agent: leader,
                from: Wpos(0),
            },
        )
        .await?;
        let mut saw_answer = false;
        let mut completed = false;
        for (_, row) in log.rows {
            match row {
                LogEvent::Request { inputs, .. }
                    if inputs.iter().any(|input| input.message == Some(answer)) =>
                {
                    saw_answer = true
                }
                LogEvent::Replied { .. } if saw_answer => completed = true,
                _ => {}
            }
        }
        if completed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let rewound = call(
        paths,
        RewindAgent {
            agent: leader,
            back: rho_agent_types::Rewind::Turns(2),
        },
    )
    .await?;
    assert!(
        rewound
            .taken_back
            .iter()
            .any(|title| title == "Can I use the test clock?")
    );
    wait_for_mail(&mut stream, |row| {
        matches!(row.event,
            ChatEvent::TakenBack { message, author, .. } if message == ask && author == leader
        )
    })
    .await?;
    Ok(format!(
        "off the chat: peer reply #{} ({}ms, no card); user ask #{}, user answer #{} ({}ms)",
        peer.0.0, peer_delay, ask.0.0, answer.0.0, user_delay
    ))
}

/// The message id of the input in `agent`'s log whose text holds `text`,
/// once a request carried it.
async fn peer_input(paths: &RuntimePaths, agent: AgentId, text: &str) -> anyhow::Result<MessageId> {
    loop {
        let log = call(
            paths,
            AgentLog {
                agent,
                from: Wpos(0),
            },
        )
        .await?;
        for (_, row) in log.rows {
            if let LogEvent::Request { inputs, .. } = row
                && let Some(input) = inputs.into_iter().find(|input| {
                    input.text.starts_with("[message from eng-") && input.text.contains(text)
                })
            {
                return input.message.context("peer mail carries its id");
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn carried_after(
    paths: &RuntimePaths,
    agent: AgentId,
    mail: MessageId,
    role: Role,
    text: &str,
) -> anyhow::Result<u64> {
    loop {
        let log = call(
            paths,
            AgentLog {
                agent,
                from: Wpos(0),
            },
        )
        .await?;
        let mut prev = None;
        for (_, row) in log.rows {
            match row {
                LogEvent::Replied { at, .. } => prev = Some(at),
                LogEvent::Request { at, inputs, .. } => {
                    if let Some(input) =
                        inputs.into_iter().find(|input| input.message == Some(mail))
                    {
                        assert_eq!(input.role, role);
                        assert!(
                            input.text.contains(text),
                            "missing framing in {:?}",
                            input.text
                        );
                        let at_prev = prev.context("no prior response for wake delay")?;
                        return Ok(at.0 - at_prev.0);
                    }
                }
                _ => {}
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn connect_chat(paths: &RuntimePaths) -> anyhow::Result<rho_rpc::Stream> {
    let mut stream = loop {
        if let Ok(stream) = connect(paths).await {
            break stream;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    write_open(&mut stream, &Open::Session).await?;
    Ok(stream)
}

async fn post(
    paths: &RuntimePaths,
    client_id: u64,
    parent: MessageId,
    text: &str,
) -> anyhow::Result<MessageId> {
    call(
        paths,
        Post {
            client_id,
            parent,
            settles: None,
            labels: vec![],
            content: vec![ContentPart::Text { text: text.into() }],
        },
    )
    .await
}

/// A thread the user starts, with no labels: its root.
async fn start_thread(
    paths: &RuntimePaths,
    client_id: u64,
    directives: Directives,
    text: &str,
) -> anyhow::Result<MessageId> {
    let started = call(
        paths,
        StartThread {
            client_id,
            labels: vec![],
            directives,
            content: vec![ContentPart::Text { text: text.into() }],
            host_label: "lab".into(),
        },
    )
    .await?;
    Ok(started.thread)
}

/// The words for a fresh agent in `dir` on a native runtime.
fn native_in(dir: &Path) -> Directives {
    Directives {
        dir: Some(dir.to_str().unwrap().into()),
        model: Some(RuntimeLabel::parse("sol-medium").unwrap()),
        ..Directives::default()
    }
}

/// The workset `agent` lives in.
async fn workset_of(
    paths: &RuntimePaths,
    agent: AgentId,
) -> anyhow::Result<rho_agent_types::WorksetId> {
    let (_, agents) = directory(paths).await?;
    agents
        .iter()
        .find(|entry| entry.agent == agent)
        .map(|entry| entry.workset)
        .context("no such agent")
}

async fn wait_for_mail(
    stream: &mut rho_rpc::Stream,
    predicate: impl Fn(&ChatRecord) -> bool,
) -> anyhow::Result<ChatRecord> {
    loop {
        if let ServerFrame::Messages { records } = read_frame(stream).await?
            && let Some(found) = records.into_iter().find(&predicate)
        {
            return Ok(found);
        }
    }
}
