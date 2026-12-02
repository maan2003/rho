# SPEC-main-push-leases: A main push needs the user's lease

## Record justification

The window's `allow main pushes` command, the host's `MainPushes` service with its Host protocol calls, and Octo's gate on git and the GitHub API together decide whether an agent may change a protected ref, and none of them alone sees both the user's word and the agent's mutation.

## Contract

This implements [a main push needs a lease](../product/agents.md#rule-a-main-push-needs-a-lease) and the [Allow main pushes](../product/agents.md#flow-allow-main-pushes) flow.

**What is protected.** These mutations of a GitHub repository need a lease, and nothing else does:
- a push that updates `main`, `master` or any `refs/tags/*`;
- every pull request merge (`merge`, `merge_async`).

The product rule names only merges onto a protected branch. Octo gates every merge because it does not know a pull request's base without another call. Fetches and pushes of any other branch run freely; the host only records that the workset reached the repository.

**What a lease covers.** A lease names one workset and one repository (`owner/name`, lowercase, without `.git`). It carries an absolute expiry, which the host sets from the length the user gave, on its own clock, so a window's clock does not move it. It covers every agent of that workset, and no other workset. A later grant replaces the earlier one, whether shorter or longer. The host keeps leases in its database across restarts, and an expired lease covers nothing.

**What the host remembers.** The host keeps in its database, across restarts, every repository each workset reached and the last refusal there that no lease has answered, with the agent refused. A refusal stands for 24 hours; after that windows no longer hear it, and a grant answers no one. The host tells windows again when a refusal lapses.

**Who grants and revokes.**
- Only the user grants a lease: `allow main pushes [duration]` (`ship-it`, 30 minutes by default), run from `window.Commands`. No key and no other system's command runs it.
- The host takes `AllowMainPushes` only from a window: a Host connection that arrived over the network (`ClientOrigin::Network`), or one whose key the user paired for good (a pairing link or an approved code), on this machine too. A key the host trusts only for the connection, as it trusts every client on its IPC socket where agents' tools connect, grants nothing, so no agent can grant, extend or replace a lease through its own connection. The refusal tells the user to pair the window: run `rho` on the host's machine and open the `rho://` link it prints.
- `revoke main pushes` ends a lease at once, from any connection.
- A thread's targets are the repositories its worksets' git reached, and, before any reached it, the GitHub repository a label of the thread binds, for each workset met there; so a lease can be granted up front, before any push is refused. The host takes a grant whether or not a refusal or a reach came first.
- A grant goes at once only from the thread whose target it is, when that workset is met in that thread alone and the target is the one refused there, or the thread's only one. Otherwise the grant names the repository, the work of the workset (its thread's label and subject) and its agents, and the user confirms it: a workset met in more than one thread, several repositories with no refusal, and every grant run off a thread or from a thread that is not the target's. A grant never reaches another thread's workset unasked.
- A grant posts the user's message `ship-it: main pushes allowed on <repo> for <length>` into the thread it is for, and settles the card there through what the user saw, as a reply does: the thread it was run in, when an agent of the workset reads that thread; else the one thread the workset is met in, which the user picked it for, never the unrelated thread it was run in; else, for a workset met in several threads, the thread the agent it answers works in now (else that of the workset's first agent in a thread). So a waiting agent wakes and the thread keeps a record. Where the message goes is settled before the lease is granted: a grant said in a thread none of the workset's agents reads is refused and grants nothing.

**What an unleased mutation gets.**
- Octo refuses it at once with a reason that begins `main push needs allow main pushes`. Nothing waits for the user.
- A git push gets the reason for each protected ref, and the push as a whole fails.
- The host records the refusal for the window, which marks the thread's title row. A later grant clears the record.
- An agent the host cannot place in a workset never gets a lease.

**Trust limits.** The boundary keeps an agent from minting a lease through the host's own interface. It does not hold against an agent that escapes it:
- Agents are not sandboxed. An agent that enrolls its own key over the local socket (`IrohPair`, `IrohApprove`, `IrohTrustInMemory`) can then connect as a paired client or over the network and pass for a window.
- Octo learns the agent from the `x-rho-agent` header, which names an agent but does not prove it. A process on the host can claim another workset's agent and use that workset's lease.
