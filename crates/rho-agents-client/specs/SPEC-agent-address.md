# SPEC-agent-address: An agent's and a workset's address

## Record justification

The plain agent form is written by `rho_chat::AgentRef` for a thread's
participants and an agent's posts, the parts under it by
`rho_agents_client::address::AgentAddress`, and a workset's log by
`rho_gui_agents::LogAddress`; every form is kept in the user's ledger and
history and read back by every GUI device and build that shares them, so no
one artifact owns it.

## Address

A workset's raw log is `log:<workset>`, where `<workset>` is the
workset's id, twelve lowercase hex digits. It shows every agent of the
workset, merged in the order the workset's rows told it. It is no place of
its own: it is a pane on the strip of the thread it was opened from, out of
the strip's `alt-h`/`alt-l` order, and never among the places a window
keeps. Workset ids are random, so the address carries no host; the agents
system finds the host from the workset's agents.

An agent is `agent:<id>`, where `<id>` is the agent's encoded id
(`eng-ht08`). The id is the host's and unique across hosts, so the address
carries no host; the agents system finds the host from the agent. The plain
form names a thread's participant and opens no screen.

What hangs under the agent is a part after the id:

- `agent:<id>/term/<n>` is terminal `<n>` the agent started in its
  workset, a number.
- `agent:<id>/desktop/<name>` is the desktop called `<name>` in the
  agent's workset, as the host's desktops stream lists it. A name never
  holds `/`; a listed desktop whose name would has no address and is not
  offered.

A terminal or a desktop is no place of its own: it is a pane beside the
thread its workset started from, as long as its host runs it, and never
among the places a window keeps. A window drops such an address an older
build kept there.

An id never holds `/`, so the id ends at the first `/`. Any other text
after the id is not an address.
