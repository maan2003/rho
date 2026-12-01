# SPEC-thread-start: The host chooses what a thread starts

## Record justification

The device's durable outbox, the host's labels, start records and mail log, and the started agent's inbox together own what a new thread starts; none alone can guard against a lost receipt or another device's view of the labels.

## Contract

A new thread is logged once as a root carrying the labels its opening words name, and its work starts even if the sending window goes away. The host alone decides what starts, from the labels as it binds them and the words' directives, which win over what a label binds. Any label bound to a swarm joins that swarm's standing agents to the thread, which then read the opening words; no fresh agent starts. Otherwise one fresh agent starts, in a clone of the `:repo` named, else of a repository label's place, else in the `:dir` named, else a directory label's, else in a scratch workset, on the `:model` named or the host's default, which must be one the host offers. The agent's origin is the root, and it reads the root first.

A start that runs `:repo` registers a label for the repository once the agent exists: a label already bound to it, else the first free of its basename and `org/name`, where a plain tag gives way and a reserved directive name is never taken. A start the host refuses before an agent exists still leaves the thread, with a `failed` stop naming the place, the host and the reason. Only such a stop is answered by a retry: a new attempt in the same thread whose labels are added to the thread's and whose directives override, one by one, those the thread's start recorded; a new agent reads the opening words before the retry's. A thread whose start ran takes no retry. Sending a start or retry again under the same client id gives the same thread or attempt, and never a second agent or stop.

The device sends a start only when its typed words could act as written. A thread works in one workspace, so words naming two (two workspace labels, or `:repo` beside `:dir`) send nothing; a swarm brings its own workspace and runtime, so beside a swarm's label any workspace or `:model` sends nothing; a plain tag goes with either. The draft shows those tokens in `design.attention`, as it does unknown ones, from the same reading of the words that the send uses. An unsent thread holding only the labels it was opened with sends nothing. Words written after a start is sent wait as its draft: they become the started thread's draft once its log holds the thread, and follow the start's words back into the draft if the host refuses it.

A label is made on the host by a start's `:repo`, by tagging a thread with a name that is no label yet, which makes it a plain tag, or by the user creating it as a plain tag or bound to a directory, a repository or an existing agent as a swarm; a name already taken is refused. A new name has at least two letters, the fewest a Draft's token has, so every label can act; a one-letter label made before that rule keeps its name and its threads.

This implements [Start a thread](../../../product/chat.md#flow-start-a-thread), [Label](../../../product/chat.md#concept-label) and [a refused start leaves a message](../../../product/agents.md#rule-a-refused-start-leaves-a-message).
