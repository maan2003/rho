"""Zulip for the workset: one poll of the host's Zulip events, the handlers
that see them, and the workset's routes, which Rust keeps across restarts
([ARCH-agent-host](../../../specs/ARCH-agent-host.md#zulip)). The same as
`rho.slack`, with Zulip's channels (streams, by name) and their topics in
place of Slack's channels and threads. Routes keep a channel's id, so a
renamed channel keeps its routes; agents see and give channel names.

`add_event_handler` gives a handler every event, until its process or
notebook ends. `route_messages`, which a policy calls at each start, routes
new messages to agents: a route gives the organization, a stream or one
topic to an agent, and the most specific route wins. A topic route hears
its whole topic, and follows the topic when someone renames it or moves
it whole; an organization or stream route hears mentions of the bot and
what its mode adds. A mention, or a post from an agent's notebook, in a
topic with no route routes that topic to the agent. An edit of a message's
text is routed as the message as edited, with its text before
(`previous_content`). A reaction added to or removed from a post from an
agent's notebook goes to that agent. Direct messages, other edits and
reactions and the bot's own posts are not routed; a handler of its own
sees them.
"""

import asyncio
import inspect
import sys
import traceback

import _rho
import rho_zulip

from . import agents
from .agents import resolve
from .prompt import label
from .slack import _Handler

#: What an organization or stream route hears besides mentions of the bot:
#: nothing more, each message that starts a topic, or every message.
MODES = ("mentions", "top_level", "all")
RETRY_SECONDS = 5

_handlers: list[_Handler] = []
_poll: asyncio.Task | None = None
_bot: int | None = None
_routing = False
#: The streams the bot is subscribed to, once the poll asked Zulip. Zulip
#: sends reactions only to a stream's subscribers, so the bot subscribes to
#: each stream it posts in.
_subscribed: set[int] = set()
#: The streams the bot subscribes itself to, whose subscription event is
#: not news.
_joining: set[int] = set()
#: Topics known to have messages before the newest: `(stream, topic)`.
_started: set[tuple[int, str]] = set()
#: Each channel's name by its id, as Zulip names it now: read when the poll
#: starts, and kept by Zulip's `stream` and `subscription` events. None
#: until read.
_names: dict[int, str] | None = None


def add_event_handler(handler):
    """Call `handler(event)`, sync or async, with each Zulip event the host
    receives from now on: `message`, `update_message` (edits and moves),
    `reaction` and `subscription`, as Zulip sends them. It runs on the loop
    it was added from, a notebook's or the workset's, one event at a time.
    `{"type": "rho_truncated"}` means the host lost events, for example when
    Zulip dropped its queue, and `{"type": "rho_error", "error": ...}` that
    it refuses the poll, such as without credentials; polling goes on.
    Lives until the process or the notebook ends.
    Returns a function that removes it."""
    entry = _Handler(handler, asyncio.get_running_loop())
    _handlers.append(entry)
    from . import _boot

    _boot._loop.call_soon_threadsafe(_start)

    def remove():
        entry.removed = True
        if entry in _handlers:
            _handlers.remove(entry)
        entry.give(None)

    return remove


def bot_user() -> int | None:
    """The bot's Zulip user id, once the poll asked Zulip."""
    return _bot


def route_messages(hand) -> None:
    """Route the workset's new Zulip messages for this run of its process:
    each one that someone hears goes to `hand(agent, event)`, sync or async,
    on the workset loop, as a `message` event, an edit too (`edited`). So
    does each reaction added to or removed from an agent's post, with
    `stream_id` and `subject`, where the post is now, added. The
    organization route's agent also gets lost-event notices and the bot's
    subscriptions to streams by others. Call once, at each start: a policy
    that does not call it routes nothing."""
    global _routing
    if _routing:
        raise RuntimeError("rho.zulip.route_messages: the workset routes already")
    _routing = True

    async def on_event(event):
        kind = event["type"]
        if kind == "update_message":
            await asyncio.to_thread(_follow_move, event)
            if "orig_content" not in event or event.get("rendering_only"):
                return
            event = await edited(event)
            if event is None:
                return
            kind = "message"
        if kind == "message":
            starts = await _starts_topic(event)
            heard = await asyncio.to_thread(_rho.zulip_who_hears, event, _bot, starts)
        elif kind == "reaction":
            heard = await asyncio.to_thread(_rho.zulip_who_hears, event, _bot)
            if heard is not None:
                if heard[1] not in (_names or {}):
                    await _read_channels()
                event = {**event, "stream_id": heard[1], "subject": heard[2], "display_recipient": _names[heard[1]]}
        elif kind == "rho_truncated" or (kind == "subscription" and event.get("op") == "add" and _added(event)):
            owner = _rho.zulip_owner()
            heard = None if owner is None else (owner,)
        else:
            return
        if heard is not None:
            result = hand(agents.Agent(heard[0]), event)
            if inspect.isawaitable(result):
                await result

    add_event_handler(on_event)


def _follow_move(event: dict) -> None:
    """Move the routes and posts that a move of messages took along."""
    moved_stream = event.get("new_stream_id")
    if "orig_subject" not in event and moved_stream is None:
        return
    from_topic = event.get("orig_subject", event.get("subject"))
    to_topic = event.get("subject", from_topic)
    stream = event["stream_id"]
    _rho.zulip_moved(stream, from_topic, moved_stream or stream, to_topic, event["message_ids"], event["propagate_mode"])


def _added(event: dict) -> bool:
    """Someone else subscribed the bot to a stream; the bot's own
    subscriptions, from its posts, are not news."""
    added = False
    for stream in event.get("subscriptions", []):
        if stream["stream_id"] in _joining:
            _joining.discard(stream["stream_id"])
        else:
            added = True
    return added


async def _starts_topic(event: dict) -> bool:
    """Whether a new message is the first of its topic. Asked of Zulip only
    when a `top_level` route covers the stream."""
    message = event["message"]
    if message.get("type") != "stream" or "previous_content" in event:
        return False
    stream, topic = message["stream_id"], message["subject"]
    if (stream, topic) in _started:
        return False
    found = _rho.zulip_routes()
    route = found["streams"].get(stream) or found["organization"]
    if route is None or route["mode"] != "top_level":
        return False
    narrow = [{"operator": "channel", "operand": stream}, {"operator": "topic", "operand": topic}]
    first = await rho_zulip.call("GET", "messages", anchor="oldest", num_before=0, num_after=1, narrow=narrow)
    _started.add((stream, topic))
    return [m["id"] for m in first["messages"]] == [message["id"]]


def route(agent_id: str, channel: str | None = None, topic: str | None = None, mode: str | None = None) -> None:
    """Route the organization, a channel by name, or with `topic` one topic
    of the channel, to the agent `agent_id` names ("eng-<id>", "adv-<id>" or
    the bare id), replacing its route. An organization or channel route
    hears mentions and what its `mode` adds ("mentions" without one); a
    topic route hears its whole topic and takes no mode. The route keeps the
    channel through a rename."""
    _rho.zulip_route(agents.Agent(resolve(agent_id)).id, _channel_id(channel), topic, mode)


def unroute(channel: str | None = None, topic: str | None = None) -> None:
    """Remove the route of the organization, a channel or a topic."""
    _rho.zulip_unroute(_channel_id(channel), topic)


def owner(channel: str | None = None, topic: str | None = None) -> str | None:
    """The agent id, as agents name it ("eng-<id>"), of the most specific
    route that covers the topic, the channel, or the organization."""
    agent = _rho.zulip_owner(_channel_id(channel), topic)
    return None if agent is None else label(agent)


def routes() -> dict:
    """Every route, with channels and agent ids as agents name them:
    `{"organization": {"agent", "mode"} | None, "channels": {name: {"agent",
    "mode"}}, "topics": {(channel, topic): agent}}`. A channel Zulip no
    longer has shows as its id."""
    found = _rho.zulip_routes()
    wide = lambda route: route and {**route, "agent": label(route["agent"])}
    return {
        "organization": wide(found["organization"]),
        "channels": {_shown(stream): wide(route) for stream, route in found["streams"].items()},
        "topics": {(_shown(stream), topic): label(agent) for (stream, topic), agent in found["topics"].items()},
    }


def channel_name(stream: int) -> str:
    """A channel's name, as Zulip names it now."""
    names = _known()
    if stream not in names:
        _refresh()
        names = _known()
    return names[stream]


def _shown(stream: int):
    return (_names or {}).get(stream, stream)


def _channel_id(name: str | None) -> int | None:
    """The id of the channel `name` names now, read again from Zulip when
    no channel known has that name."""
    if name is None:
        return None
    for refreshed in (False, True):
        if refreshed:
            _refresh()
        found = [id for id, known in _known().items() if known == name]
        if found:
            return found[0]
    raise KeyError(f"no channel #{name}")


def _known() -> dict[int, str]:
    if _names is None:
        _refresh()
    return _names


def _refresh() -> None:
    """Read the channels again, on the workset loop, which the poll runs
    on; a caller there must wait for the poll instead."""
    from . import _boot

    try:
        on_loop = asyncio.get_running_loop() is _boot._loop
    except RuntimeError:
        on_loop = False
    if on_loop:
        if _names is None:
            raise RuntimeError("rho.zulip has not read the channels yet")
        return
    asyncio.run_coroutine_threadsafe(_read_channels(), _boot._loop).result(30)


async def _read_channels() -> None:
    global _names
    found = await rho_zulip.call("GET", "streams")
    names = {stream["stream_id"]: stream["name"] for stream in found["streams"]}
    for stream in (await rho_zulip.call("GET", "users/me/subscriptions"))["subscriptions"]:
        names[stream["stream_id"]] = stream["name"]
    _names = names


def _rename(event: dict) -> None:
    """Keep `_names` as Zulip's `stream` and `subscription` events say."""
    global _names
    if _names is None:
        return
    kind, op = event.get("type"), event.get("op")
    if kind == "stream" and op == "update" and event.get("property") == "name":
        _names[event["stream_id"]] = event["value"]
    elif (kind, op) in (("stream", "create"), ("subscription", "add")):
        for stream in event.get("streams", event.get("subscriptions", [])):
            _names[stream["stream_id"]] = stream["name"]
    elif (kind, op) == ("stream", "delete"):
        for stream in event.get("streams", []):
            _names.pop(stream["stream_id"], None)


async def edited(event: dict) -> dict | None:
    """An `update_message` event that changed a message's text as a
    `message` event: the message as edited, as Zulip has it now, with
    `previous_content`, its text before. None when the message is gone."""
    try:
        reply = await rho_zulip.call("GET", f"messages/{event['message_id']}", apply_markdown=False)
    except rho_zulip.ZulipError as error:
        print(f"rho: reading an edited Zulip message: {error}", file=sys.stderr)
        return None
    return {"type": "message", "message": reply["message"], "flags": event.get("flags", []), "previous_content": event["orig_content"]}


def render(event: dict) -> str:
    """An event as an agent reads it: where it is first, so the agent can
    answer there, by channel name, topic and message id."""
    kind = event["type"]
    if kind == "rho_truncated":
        return "[Zulip] The agent host lost Zulip events. Read your topics again with `rho_zulip.call(\"GET\", \"messages\", ...)`."
    if kind == "subscription":
        streams = ", ".join(f"#{stream['name']}" for stream in event.get("subscriptions", []))
        return f"[Zulip {streams}] The bot was added to this channel."
    if kind == "reaction":
        did, to = ("reacted with", "to") if event["op"] == "add" else ("removed", "from")
        return f"[Zulip #{event['display_recipient']} topic {event['subject']}, id {event['message_id']}] user {event['user_id']} {did} :{event['emoji_name']}: {to} your post."
    message = event["message"]
    where = f"#{message['display_recipient']} topic {message['subject']}, id {message['id']}"
    sender = f"{message.get('sender_full_name')} ({message['sender_id']})"
    if "previous_content" in event:
        return f"[Zulip {where}, edited by {sender}]\n{message['content']}\n[before the edit]\n{event['previous_content']}"
    return f"[Zulip {where}, from {sender}]\n{message['content']}"


async def _posted(arguments: dict, reply: dict) -> None:
    """A notebook sent a message: in a workset that routes Zulip, reactions
    to the post go to the notebook's agent, and its topic is routed to that
    agent unless it has a route. The bot subscribes to the stream, so that
    Zulip sends it the reactions."""
    agent = _rho.current_agent()
    if agent is None or not _routing or arguments.get("type") not in ("stream", "channel"):
        return
    stream = await _stream_id(arguments["to"])
    _rho.zulip_posted(reply["id"], stream, arguments["topic"], agent)
    if stream not in _subscribed:
        _joining.add(stream)
        name = (await rho_zulip.call("GET", f"streams/{stream}"))["stream"]["name"]
        await rho_zulip.call("POST", "users/me/subscriptions", subscriptions=[{"name": name}])
        _subscribed.add(stream)


async def _stream_id(to) -> int:
    """A stream as `POST messages` takes it: its id, or its name, alone or
    in a list."""
    if isinstance(to, list):
        (to,) = to
    if isinstance(to, int) or (isinstance(to, str) and to.isdigit()):
        return int(to)
    return (await rho_zulip.call("GET", "get_stream_id", stream=to))["stream_id"]


rho_zulip.posted = _posted


def _start() -> None:
    """On the workset loop: poll, unless it does already."""
    global _poll
    if _poll is None:
        from . import _boot

        _poll = _boot.spawn(_serve())


async def _serve() -> None:
    global _bot
    events = rho_zulip.Events(_Log())
    # The first poll sets the cursor at once, so that what arrives while
    # Zulip says who the bot is still reaches the handlers.
    first = None
    refused = False
    while True:
        try:
            if first is None:
                first = await events.poll(timeout=0)
            if _bot is None:
                _bot = (await rho_zulip.call("GET", "users/me"))["user_id"]
                subscriptions = await rho_zulip.call("GET", "users/me/subscriptions")
                _subscribed.update(stream["stream_id"] for stream in subscriptions["subscriptions"])
                await _read_channels()
            batch, first = first or await events.poll(), []
            for event in batch:
                if event.get("type") == "rho_truncated":
                    # Renames may be among the lost events.
                    await _read_channels()
                _rename(event)
                if event.get("type") == "subscription" and event.get("op") in ("add", "remove"):
                    ids = {stream["stream_id"] for stream in event.get("subscriptions", [])}
                    if event["op"] == "add":
                        _subscribed.update(ids)
                    else:
                        _subscribed.difference_update(ids)
                for handler in list(_handlers):
                    if not handler.give(event) and handler in _handlers:
                        _handlers.remove(handler)
        except rho_zulip.ZulipError as error:
            # Said to the handlers once, until a poll succeeds.
            if not refused:
                refused = True
                for handler in list(_handlers):
                    handler.give({"type": "rho_error", "error": error.code})
            await asyncio.sleep(RETRY_SECONDS)
            continue
        except Exception:
            print("rho: polling Zulip:", file=sys.stderr)
            traceback.print_exc()
            await asyncio.sleep(RETRY_SECONDS)
            continue
        refused = False


class _Log:
    """`Events` says on stderr that the host is unreachable."""

    def warning(self, text):
        print(f"rho: {text}", file=sys.stderr)
