//! Steering an agent: each change the user picks, carried to its host.
//! Which agent is the command's to resolve ([`super::commands`]); here
//! the agent is known.

use std::rc::Rc;

use gpui::{Context, Entity, Window};
use rho_agent_types::{AgentId, Rewind};
pub(super) use rho_agents_client::steering::{NOT_ATTACHED, unreachable};
use rho_agents_client::steering::{rewound, switchable};
use rho_agents_client::protocol::worksets::{Cancel, CancelResult, RewindAgent, StopAgent};
use rho_agents_client::snippets;
use rho_frame::{Candidate, Frame};
use rho_window::style::StyleClass;

use super::AgentsSystem;

/// Takes the agent `back`: its last turns, or every turn after a step of
/// its transcript; it waits for the user.
pub(super) fn rewind(
    system: &Entity<AgentsSystem>,
    agent: AgentId,
    back: Rewind,
    cx: &mut Context<Frame>,
) {
    let system = system.read(cx);
    let frame = system.frame.clone();
    let Some(agents) = system.agents_for(agent) else {
        frame.echo(NOT_ATTACHED, StyleClass::SystemInfo, cx);
        return;
    };
    let label = system.label(agent, cx).0;
    let reply = agents.call(RewindAgent { agent, back });
    cx.spawn(async move |_, cx| {
        let result = reply.await;
        cx.update(|cx| match result {
            Ok(undone) => frame.echo(
                rewound(&label, back, &undone.taken_back),
                StyleClass::SystemInfo,
                cx,
            ),
            Err(error) => frame.echo(
                format!("rewind agent: {error:#}"),
                StyleClass::SystemImportant,
                cx,
            ),
        });
    })
    .detach();
}

/// Shortens what the agent holds in mind.
pub(super) fn compact(system: &Entity<AgentsSystem>, agent: AgentId, cx: &mut Context<Frame>) {
    system.update(cx, |system, cx| {
        let label = system.label(agent, cx).0;
        system.eval(
            agent,
            "compact agent",
            snippets::compact(agent),
            Some(format!("compacted: {label}")),
            cx,
        );
    });
}

/// Starts the agent's model cache afresh.
pub(super) fn reset_cache(system: &Entity<AgentsSystem>, agent: AgentId, cx: &mut Context<Frame>) {
    system.update(cx, |system, cx| {
        let label = system.label(agent, cx).0;
        system.eval(
            agent,
            "reset agent cache",
            snippets::new_cache_key(agent),
            Some(format!("reset cache: {label}")),
            cx,
        );
    });
}

/// Changes the agent's runtime to the one typed after the command's name,
/// or asks which, offering what its host's catalogue has of the agent's
/// kind.
pub(super) fn set_runtime(
    system: &Entity<AgentsSystem>,
    agent: AgentId,
    typed: Option<String>,
    frame: &mut Frame,
    window: &mut Window,
    cx: &mut Context<Frame>,
) {
    let (current, catalogue, choices) = {
        let system = system.read(cx);
        let registry = system.registry();
        let Some(spec) = registry.agent_spec(agent) else {
            frame.echo("the agent is unavailable", StyleClass::SystemInfo, cx);
            return;
        };
        let Some(catalogue) = registry
            .host_of_agent(agent)
            .and_then(|host| registry.host_endpoint(host))
            .and_then(|endpoint| system.mail.read(cx).runtime_catalogue(endpoint))
        else {
            frame.echo(
                "the agent's host has not said its runtimes",
                StyleClass::SystemInfo,
                cx,
            );
            return;
        };
        let current = spec.runtime_label();
        let can_change_kind = registry
            .agent_facts(agent)
            .runtime
            .is_some_and(|heard| heard.state.may_change_runtime_kind);
        let choices = switchable(&catalogue, spec.runtime, &current, can_change_kind);
        (current, catalogue, choices)
    };
    let prompt = format!("runtime ({current}):");
    let system = system.clone();
    let change = move |frame: &mut Frame, input: &str, cx: &mut Context<Frame>| {
        let input = input.trim();
        if input.is_empty() {
            frame.echo("choose a runtime", StyleClass::SystemInfo, cx);
            return;
        }
        match catalogue.label(input) {
            Ok(runtime) => system.update(cx, |system, cx| {
                system.eval(
                    agent,
                    "set agent runtime",
                    snippets::set_runtime(agent, &runtime),
                    Some(format!(
                        "runtime: {} · {} (was {current})",
                        system.label(agent, cx).0,
                        runtime.label(),
                    )),
                    cx,
                );
            }),
            Err(error) => frame.echo(
                &format!("set agent runtime: {error}"),
                StyleClass::SystemInfo,
                cx,
            ),
        }
    };
    if let Some(typed) = typed {
        return change(frame, &typed, cx);
    }
    frame.open_prompt(
        prompt,
        Rc::new(move |_, needle, _| {
            let needle = needle.to_ascii_lowercase();
            choices
                .iter()
                .filter(|runtime| runtime.contains(&needle))
                .map(|runtime| Candidate {
                    value: runtime.clone(),
                    description: String::new(),
                })
                .collect()
        }),
        Rc::new(move |frame, input, _, cx| change(frame, &input, cx)),
        window,
        cx,
    );
}

/// Ends the agent's work; its transcript stays.
pub(super) fn stop(system: &Entity<AgentsSystem>, agent: AgentId, cx: &mut Context<Frame>) {
    let system = system.read(cx);
    let frame = system.frame.clone();
    let Some(agents) = system.agents_for(agent) else {
        frame.echo(NOT_ATTACHED, StyleClass::SystemImportant, cx);
        return;
    };
    let reply = agents.call(StopAgent { agent });
    let label = system.label(agent, cx).0;
    cx.spawn(async move |_, cx| {
        let reply = reply.await;
        cx.update(|cx| match reply {
            Ok(()) => frame.echo(
                format!("stopped by you: {label}"),
                StyleClass::SystemInfo,
                cx,
            ),
            Err(error) => frame.echo(
                format!("did not stop {label}: {error:#}"),
                StyleClass::SystemImportant,
                cx,
            ),
        });
    })
    .detach();
}

/// Stops what the agent is asking its model now.
pub(super) fn cancel(system: &Entity<AgentsSystem>, agent: AgentId, cx: &mut Context<Frame>) {
    let system = system.read(cx);
    let frame = system.frame.clone();
    let Some(agents) = system.agents_for(agent) else {
        frame.echo(NOT_ATTACHED, StyleClass::SystemInfo, cx);
        return;
    };
    let reply = agents.call(Cancel { agent });
    let label = system.label(agent, cx).0;
    cx.spawn(async move |_, cx| {
        let result = reply.await;
        cx.update(|cx| match result {
            Ok(CancelResult::WasAsking) => {
                frame.echo(format!("cancelled: {label}"), StyleClass::SystemInfo, cx)
            }
            Ok(CancelResult::NoRequest) => frame.echo(
                format!("not cancelled: {label} · it was not asking its model"),
                StyleClass::SystemInfo,
                cx,
            ),
            Err(error) => frame.echo(
                format!("cancel agent request: {error:#}"),
                StyleClass::SystemImportant,
                cx,
            ),
        });
    })
    .detach();
}

