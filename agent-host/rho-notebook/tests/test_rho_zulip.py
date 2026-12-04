"""Exercise rho_zulip against a Zulip-server-shaped Unix socket."""
import asyncio
import json
import os
import tempfile
import unittest
import urllib.parse
from unittest.mock import patch

import rho_zulip


class FakeZulipServer:
    """Answers each request with the next of `replies`: `(status, body)`,
    a body of bytes as it is, else as JSON."""

    def __init__(self, directory, replies):
        self.path, self.replies, self.requests = directory + "/zulip.sock", list(replies), []

    async def serve(self, reader, writer):
        while line := await reader.readline():
            method, target, _ = line.decode().split()
            headers = {}
            while line := (await reader.readline()).decode().strip():
                key, value = line.split(":", 1)
                headers[key.lower()] = value.strip()
            body = await reader.readexactly(int(headers.get("content-length", 0)))
            self.requests.append((method, target, headers.get("content-type", ""), body))
            status, reply = self.replies.pop(0)
            payload = reply if isinstance(reply, bytes) else json.dumps(reply).encode()
            kind = "application/octet-stream" if isinstance(reply, bytes) else "application/json"
            writer.write(f"HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {len(payload)}\r\n\r\n".encode() + payload)
            await writer.drain()
        writer.close()


OK = {"result": "success", "msg": ""}


class RhoZulipTest(unittest.IsolatedAsyncioTestCase):
    async def run_with(self, replies, body):
        with tempfile.TemporaryDirectory() as directory:
            fake = self.fake = FakeZulipServer(directory, replies)
            server = await asyncio.start_unix_server(fake.serve, fake.path)
            with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}):
                try:
                    return await body()
                finally:
                    client = rho_zulip._clients.pop(asyncio.get_running_loop(), None)
                    if client is not None:
                        await client.aclose()
                    server.close()

    async def test_arguments_go_as_zulip_takes_them(self):
        narrow = [{"operator": "channel", "operand": 3}]

        async def body():
            await rho_zulip.call("GET", "messages", anchor="oldest", num_after=1, narrow=narrow, apply_markdown=False)
            await rho_zulip.call("PATCH", "messages/5", topic="done", propagate_mode="change_all", stream_id=None)

        await self.run_with([(200, OK), (200, OK)], body)
        (get, patch_) = self.fake.requests
        self.assertEqual(get[0], "GET")
        path, query = get[1].split("?")
        self.assertEqual(path, "/api/v1/messages")
        self.assertEqual(
            urllib.parse.parse_qs(query),
            {"anchor": ["oldest"], "num_after": ["1"], "narrow": [json.dumps(narrow)], "apply_markdown": ["false"]},
        )
        self.assertEqual(patch_[:3], ("PATCH", "/api/v1/messages/5", "application/x-www-form-urlencoded"))
        # None is left out, not sent as null.
        self.assertEqual(urllib.parse.parse_qs(patch_[3].decode()), {"topic": ["done"], "propagate_mode": ["change_all"]})

    async def test_an_error_reply_raises_with_its_code(self):
        async def body():
            with self.assertRaises(rho_zulip.ZulipError) as caught:
                await rho_zulip.call("GET", "users/me/apikey")
            return caught.exception

        error = await self.run_with([(404, {"result": "error", "code": "RHO_ENDPOINT_UNAVAILABLE", "msg": "no"})], body)
        self.assertEqual((error.code, error.msg), ("RHO_ENDPOINT_UNAVAILABLE", "no"))

    async def test_a_sent_message_goes_to_the_posted_hook_with_its_arguments(self):
        seen = []

        async def hook(arguments, reply):
            seen.append((arguments, reply["id"]))

        async def body():
            with patch.object(rho_zulip, "posted", hook):
                await rho_zulip.call("POST", "messages", type="stream", to=3, topic="t", content="hi")
                await rho_zulip.call("POST", "messages/9/reactions", emoji_name="tada")
                with self.assertRaises(rho_zulip.ZulipError):
                    await rho_zulip.call("POST", "messages", type="stream", to=3, topic="t", content="again")

        await self.run_with([(200, {**OK, "id": 9}), (200, OK), (400, {"result": "error", "code": "BAD_REQUEST", "msg": "x"})], body)
        self.assertEqual(seen, [({"type": "stream", "to": 3, "topic": "t", "content": "hi"}, 9)])

    async def test_suggested_replies_go_as_the_widget_roboman_chat_takes(self):
        async def body():
            await rho_zulip.call("POST", "messages", type="stream", to=3, topic="t", content="Deploy?", suggest=["Deploy now", "Wait"])
            for method, path, extra in (("GET", "messages", {}), ("POST", "messages/9/reactions", {}), ("POST", "messages", {"widget_content": {}})):
                with self.assertRaises(ValueError):
                    await rho_zulip.call(method, path, suggest=["Yes"], **extra)

        await self.run_with([(200, {**OK, "id": 9})], body)
        (post,) = self.fake.requests
        sent = urllib.parse.parse_qs(post[3].decode())
        self.assertNotIn("suggest", sent)
        self.assertEqual(
            json.loads(sent["widget_content"][0]),
            {"widget_type": "suggested_replies", "extra_data": {"replies": ["Deploy now", "Wait"]}},
        )

    async def test_files_go_up_as_multipart_and_come_down_by_their_path(self):
        async def body():
            uploaded = await rho_zulip.upload("report.txt", b"the report")
            data = await rho_zulip.download(uploaded["url"])
            with self.assertRaises(rho_zulip.ZulipError) as caught:
                await rho_zulip.download("/user_uploads/2/ab/gone.txt")
            return uploaded, data, caught.exception

        uploaded, data, error = await self.run_with([
            (200, {**OK, "url": "/user_uploads/2/ab/report.txt"}),
            (200, b"the report"),
            (404, {"result": "error", "code": "BAD_REQUEST", "msg": "Invalid upload"}),
        ], body)
        self.assertEqual(data, b"the report")
        self.assertEqual(error.msg, "Invalid upload")
        up, down, _ = self.fake.requests
        self.assertEqual(up[:2], ("POST", "/api/v1/user_uploads"))
        self.assertTrue(up[2].startswith("multipart/form-data"))
        self.assertIn(b'name="file"; filename="report.txt"', up[3])
        self.assertEqual(down[1], "/rho/download?path=%2Fuser_uploads%2F2%2Fab%2Freport.txt")

    async def test_events_follow_the_cursor_and_say_once_that_events_were_lost(self):
        lost = {"type": "rho_truncated"}
        message = {"type": "message", "id": 1}

        async def body():
            events = rho_zulip.Events(None)
            return [await events.poll(timeout=0), await events.poll(), await events.poll(), await events.poll()]

        batches = await self.run_with([
            (200, {**OK, "cursor": "a", "truncated": False, "events": []}),
            (200, {**OK, "cursor": "b", "truncated": True, "events": [message]}),
            (200, {**OK, "cursor": "c", "truncated": True, "events": [lost, message]}),
            (200, {**OK, "cursor": "d", "truncated": False, "events": [lost]}),
        ], body)
        self.assertEqual(batches, [[], [lost, message], [lost, message], [lost]])
        targets = [target for _, target, _, _ in self.fake.requests]
        self.assertEqual(targets, ["/rho/events?timeout=0", "/rho/events?timeout=20&cursor=a",
                                   "/rho/events?timeout=20&cursor=b", "/rho/events?timeout=20&cursor=c"])


if __name__ == "__main__":
    unittest.main()
