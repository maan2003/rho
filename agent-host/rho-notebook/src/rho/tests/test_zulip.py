"""The workset's Zulip: one poll, its handlers, the routing loop, edits and
moves, and posts that route a topic. Which agent hears what is Rust's, and
tested there; here the fake `_rho` answers with routes a test sets."""

import asyncio
import time

import rho_zulip

from .support import WorksetCase, add_agent, claude, wait_for

from rho import workset, zulip

BOT = 11


def message(id, content, topic="deploy", stream=3, sender=9, mentioned=False):
    return {
        "type": "message",
        "flags": ["mentioned"] if mentioned else [],
        "message": {"id": id, "type": "stream", "sender_id": sender, "sender_full_name": "Alice",
                    "stream_id": stream, "display_recipient": "general", "subject": topic, "content": content},
    }


def reaction(message_id, op="add"):
    return {"type": "reaction", "op": op, "user_id": 9, "message_id": message_id, "emoji_name": "tada"}


#: Alice edits message 50 to mention the bot.
EDIT = {"type": "update_message", "user_id": 9, "message_id": 50, "message_ids": [50], "stream_id": 3,
        "orig_content": "hi", "content": "@**roboman** hi", "flags": ["mentioned"], "rendering_only": False}
#: Zulip renders a link preview into message 50: no new text.
RENDERED = dict(EDIT, rendering_only=True)
#: Someone renames the whole topic "deploy" of stream 3 to "done" in stream 4.
MOVE = {"type": "update_message", "user_id": 9, "message_id": 50, "message_ids": [50, 51], "stream_id": 3,
        "new_stream_id": 4, "orig_subject": "deploy", "subject": "done", "propagate_mode": "change_all", "flags": []}
#: Only the stream changes: Zulip says the topic's name once.
STREAM_MOVE = {"type": "update_message", "user_id": 9, "message_id": 52, "message_ids": [52], "stream_id": 3,
               "new_stream_id": 5, "subject": "ops", "propagate_mode": "change_one", "flags": []}
ADDED = {"type": "subscription", "op": "add", "subscriptions": [{"stream_id": 6, "name": "ops"}]}


class FakeHost:
    """The host's Zulip server: the batches `/rho/events` returns, then
    nothing, and Zulip's answers to calls."""

    def __init__(self, test, batches, edited=None, first_in_topic=None):
        self.batches = list(batches)
        self.polls = 0
        self.log = []
        originals = (rho_zulip.Events.poll, rho_zulip.call)

        async def poll(events, timeout=20):
            self.log.append(("poll", timeout))
            if timeout == 0:
                return []
            self.polls += 1
            while not self.batches:
                await asyncio.sleep(0.01)
            return self.batches.pop(0)

        async def call(method, path, **arguments):
            self.log.append((method, path, arguments))
            if path == "users/me":
                return {"result": "success", "user_id": BOT}
            if path == "users/me/subscriptions" and method == "GET":
                return {"result": "success", "subscriptions": [{"stream_id": 3, "name": "general"}]}
            if path == "messages/50":
                return {"result": "success", "message": edited}
            if path == "messages":
                return {"result": "success", "messages": [{"id": first_in_topic}]}
            if path == "get_stream_id":
                return {"result": "success", "stream_id": 7}
            if path.startswith("streams/"):
                return {"result": "success", "stream": {"name": f"stream {path[8:]}"}}
            return {"result": "success"}

        rho_zulip.Events.poll, rho_zulip.call = poll, call

        def restore():
            rho_zulip.Events.poll, rho_zulip.call = originals

        test.addCleanup(restore)


class ZulipCase(WorksetCase):
    batches = []
    edited = None
    first_in_topic = None

    def setUp(self):
        zulip._handlers.clear()
        zulip._poll = None
        zulip._bot = None
        zulip._routing = False
        zulip._subscribed.clear()
        zulip._joining.clear()
        zulip._started.clear()
        self.host = FakeHost(self, self.batches, self.edited, self.first_in_topic)
        super().setUp()


ROUTING = """
from rho import zulip
got = []
zulip.route_messages(lambda agent, event: got.append((agent.id, event)))
"""

#: Message 50 as Zulip has it after the edit.
EDITED = message(50, "@**roboman** hi", mentioned=True)["message"]


class Routing(ZulipCase):
    init = ROUTING
    batches = [
        [message(40, "@**roboman** hi", mentioned=True), message(41, "nobody hears this"), reaction(39), ADDED],
        [{"type": "rho_truncated"}, message(42, "a reply"), reaction(45), reaction(45, op="remove")],
        [RENDERED, EDIT, MOVE, STREAM_MOVE],
    ]
    edited = EDITED

    def seed(self, state):
        self.main = add_agent(state, claude(), cwd="/")
        self.child = add_agent(state, claude(), cwd="/")
        state.zulip_owner = self.main
        state.zulip_routes = {40: (self.main, 3, "deploy"), 42: (self.child, 3, "deploy"),
                              ("reaction", 45): (self.child, 4, "done"), 50: (self.child, 3, "deploy")}

    def test_each_heard_message_and_each_organization_event_reaches_its_agent(self):
        got = workset.namespace["got"]
        wait_for(lambda: len(got) == 7, "seven routed events")
        kinds = [(agent, event["type"], event.get("message", {}).get("id") or event.get("message_id")) for agent, event in got]
        self.assertEqual(kinds, [
            (self.main, "message", 40),
            (self.main, "subscription", None),
            (self.main, "rho_truncated", None),
            (self.child, "message", 42),
            (self.child, "reaction", 45),
            (self.child, "reaction", 45),
            (self.child, "message", 50),
        ])
        # A reaction comes with where the post is now.
        self.assertEqual(got[4][1], {**reaction(45), "stream_id": 4, "subject": "done"})
        # An edit comes as the message as Zulip has it now, with the text before.
        self.assertEqual(got[6][1], {"type": "message", "message": EDITED, "flags": ["mentioned"], "previous_content": "hi"})
        # Rust was asked about each message, each reaction and the edit,
        # with the bot's user id; a rendering pass and moves are not messages.
        self.assertEqual(
            [args for name, args in self.state.calls if name == "zulip_who_hears"],
            [("message", 40, BOT, False), ("message", 41, BOT, False), ("reaction", ("reaction", 39), BOT, False),
             ("message", 42, BOT, False), ("reaction", ("reaction", 45), BOT, False),
             ("reaction", ("reaction", 45), BOT, False), ("message", 50, BOT, False)],
        )
        # Routes and posts followed both moves, the stream-only one too.
        self.assertEqual(self.state.zulip_moves, [
            (3, "deploy", 4, "done", [50, 51], "change_all"),
            (3, "ops", 5, "ops", [52], "change_one"),
        ])
        self.assertEqual(
            zulip.render(got[4][1]),
            "[Zulip stream 4 topic done, id 45] user 9 reacted with :tada: to your post.",
        )
        self.assertEqual(
            zulip.render(got[5][1]),
            "[Zulip stream 4 topic done, id 45] user 9 removed :tada: from your post.",
        )
        self.assertEqual(
            zulip.render(got[6][1]),
            "[Zulip #general (3) topic deploy, id 50, edited by Alice (9)]\n@**roboman** hi\n[before the edit]\nhi",
        )
        self.assertEqual(zulip.render(got[1][1]), "[Zulip #ops (6)] The bot was added to this channel.")

    def test_the_cursor_is_set_before_zulip_says_who_the_bot_is(self):
        wait_for(lambda: len(self.host.log) >= 4, "four host calls")
        self.assertEqual(
            self.host.log[:4],
            [("poll", 0), ("GET", "users/me", {}), ("GET", "users/me/subscriptions", {}), ("poll", 20)],
        )

    def test_a_second_router_is_refused(self):
        with self.assertRaises(RuntimeError):
            zulip.route_messages(lambda agent, event: None)


class TopLevel(ZulipCase):
    """A `top_level` route hears the message that starts a topic: Zulip is
    asked only under such a route, once per topic."""

    init = ROUTING
    first_in_topic = 60
    batches = [[message(60, "new topic", topic="new"), message(61, "second", topic="new"),
                message(70, "elsewhere", stream=8, topic="new")]]

    def seed(self, state):
        state.zulip_table = {"organization": None, "streams": {3: {"agent": "x", "mode": "top_level"}}, "topics": {}}

    def test_only_the_first_message_of_a_topic_starts_it(self):
        wait_for(lambda: len([c for c in self.state.calls if c[0] == "zulip_who_hears"]) == 3, "three messages")
        self.assertEqual(
            [args[3] for name, args in self.state.calls if name == "zulip_who_hears"],
            [True, False, False],
        )
        asked = [entry for entry in self.host.log if entry[:2] == ("GET", "messages")]
        self.assertEqual(asked, [("GET", "messages", {
            "anchor": "oldest", "num_before": 0, "num_after": 1,
            "narrow": [{"operator": "channel", "operand": 3}, {"operator": "topic", "operand": "new"}],
        })])


class Posting(ZulipCase):
    def seed(self, state):
        self.main = add_agent(state, claude(), cwd="/")

    def post(self, arguments, id):
        asyncio.run(zulip._posted(arguments, {"result": "success", "id": id}))

    def test_a_post_is_the_notebook_agents_and_subscribes_the_bot_once(self):
        zulip._routing = True
        zulip._subscribed.add(3)
        self.state.current = self.main
        self.post({"type": "stream", "to": 3, "topic": "deploy", "content": "x"}, 80)
        self.post({"type": "channel", "to": "ops", "topic": "t", "content": "x"}, 81)
        self.post({"type": "stream", "to": ["ops"], "topic": "t", "content": "y"}, 82)
        self.post({"type": "direct", "to": [9], "content": "x"}, 83)
        self.assertEqual(self.state.zulip_posts, [(80, 3, "deploy", self.main), (81, 7, "t", self.main), (82, 7, "t", self.main)])
        subscribed = [entry for entry in self.host.log if entry[:2] == ("POST", "users/me/subscriptions")]
        self.assertEqual(subscribed, [("POST", "users/me/subscriptions", {"subscriptions": [{"name": "stream 7"}]})])
        # Its own subscription is not news; another one is.
        self.assertFalse(zulip._added({"type": "subscription", "op": "add", "subscriptions": [{"stream_id": 7, "name": "stream 7"}]}))
        self.assertTrue(zulip._added({"type": "subscription", "op": "add", "subscriptions": [{"stream_id": 7, "name": "stream 7"}]}))

    def test_posts_route_nothing_off_a_notebook_or_in_a_workset_that_does_not_route(self):
        self.state.current = self.main
        self.post({"type": "stream", "to": 3, "topic": "deploy", "content": "x"}, 80)
        zulip._routing = True
        self.state.current = None
        self.post({"type": "stream", "to": 3, "topic": "deploy", "content": "x"}, 80)
        self.assertEqual(self.state.zulip_posts, [])


class Naming(ZulipCase):
    """Agents name each other "eng-<id>"; the routes keep bare ids."""

    def seed(self, state):
        self.main = add_agent(state, claude(), cwd="/")

    def test_routes_take_and_give_agent_ids_as_agents_write_them(self):
        zulip.route(f"eng-{self.main}", 3)
        zulip.route(self.main, 3, topic="deploy")
        zulip.route(f"eng-{self.main[:4]}", mode="all")
        routed = [args for name, args in self.state.calls if name == "zulip_route"]
        self.assertEqual(routed, [(self.main, 3, None, None), (self.main, 3, "deploy", None), (self.main, None, None, "all")])
        self.assertIsNone(zulip.owner(3))
        self.state.zulip_owner = self.main
        self.assertEqual(zulip.owner(3), f"eng-{self.main}")
        self.state.zulip_table = {
            "organization": {"agent": self.main, "mode": "mentions"},
            "streams": {3: {"agent": self.main, "mode": "all"}},
            "topics": {(3, "deploy"): self.main},
        }
        label = f"eng-{self.main}"
        self.assertEqual(zulip.routes(), {
            "organization": {"agent": label, "mode": "mentions"},
            "streams": {3: {"agent": label, "mode": "all"}},
            "topics": {(3, "deploy"): label},
        })
