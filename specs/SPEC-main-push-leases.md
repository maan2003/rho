# SPEC-main-push-leases: A main push needs the user's lease

## Record justification

The window's `allow main pushes` command, the host's `MainPushes` service with its Host protocol calls, and Octo's gate on git and the GitHub API together decide whether an agent may change a protected ref, and none of them alone sees both the user's word and the agent's mutation.

## Contract

This implements [a main push needs a lease](../product/agents.md#rule-a-main-push-needs-a-lease) and the [Allow main pushes](../product/agents.md#flow-allow-main-pushes) flow.

**What is protected.** These mutations of a GitHub repository need a lease, and nothing else does:
- a push that updates `main`, `master` or any `refs/tags/*`;
- every pull request merge (`merge`, `merge_async`).

The product rule names only merges onto a protected branch. Octo gates every merge because it does not know a pull request's base without another call. Fetches and pushes of any other branch run freely; the host only records that the workset reached the repository.

**What a lease covers.** A lease names one workset and one repository (`owner/name`, lowercase, without `.git`). It carries an absolute expiry. It covers every agent of that workset, and no other workset. A later grant replaces the earlier one, whether shorter or longer. The host keeps leases in its database across restarts, and an expired lease covers nothing.

**Who grants and revokes.**
- Only the user grants a lease: `allow main pushes [duration]` (`ship-it`, 30 minutes by default), run from `window.Commands`. No key and no other system's command runs it.
- The host refuses `AllowMainPushes` on any Host connection that did not arrive over the network (`ClientOrigin::ThisMachine`). That is the local socket where agents' tools connect, so no agent can grant, extend or replace a lease through its own connection.
- `revoke main pushes` ends a lease at once, from any connection.
- When the target is ambiguous, the grant names the workset, its agents and the repository, and the user confirms it. A workset met in more than one thread always counts as ambiguous.

**What an unleased mutation gets.**
- Octo refuses it at once with a reason that begins `main push needs allow main pushes`. Nothing waits for the user.
- A git push gets the reason for each protected ref, and the push as a whole fails.
- The host records the refusal for the window, which marks the thread's title row. A later grant clears the record.
- An agent the host cannot place in a workset never gets a lease.

**Trust limits.** The boundary keeps an agent from minting a lease through the host's own interface. It does not hold against an agent that escapes it:
- Agents are not sandboxed. An agent that enrolls its own key over the local socket (`IrohApprove`, `IrohTrustInMemory`) can then connect over the network and pass for a window.
- Octo learns the agent from the `x-rho-agent` header, which names an agent but does not prove it. A process on the host can claim another workset's agent and use that workset's lease.
- The window sets the expiry on its own clock and the host checks it on its own, so clock skew moves the end of a lease.
