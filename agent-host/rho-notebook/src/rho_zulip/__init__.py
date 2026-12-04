"""Zulip for agents: Zulip's REST API, signed as the host's bot.

Not an upstream package. Calls go to the agent host's Zulip server, which
signs each one as the organization's bot and forwards a fixed list of
endpoints; see `agent-host/zulip-server`. Only async: a blocking call would
hold the notebook's event loop.

`await call("POST", "messages", type="stream", to=stream_id, topic=topic,
content=text)` returns Zulip's reply, such as `{"result": "success", "id":
...}`, and raises `ZulipError` on Zulip's error reply. Arguments go as
Zulip takes them: strings and numbers as they are, lists, dicts and
booleans as JSON. A message can carry `suggest=["Yes", "Not now"]`, the
replies a reader can click (Roboman chat's `suggested_replies` widget). `upload` and `download` move files; `Events` reads the
events of the host's queue, which the workset's `rho.zulip` polls for all
its handlers and routes.
"""

import asyncio
import json
import logging
import os
import weakref
from pathlib import Path
from typing import Any, Awaitable, Callable, Dict, List, Optional

import httpx


class ZulipError(Exception):
    """Zulip, or the host, refused the call: Zulip's error reply, with its
    `code` and `msg`."""

    def __init__(self, reply: Dict[str, Any]):
        super().__init__(f"{reply.get('code', 'BAD_REQUEST')}: {reply.get('msg', '')}")
        self.reply = reply
        self.code = reply.get("code", "BAD_REQUEST")
        self.msg = reply.get("msg", "")


#: Called with the arguments and the reply of each message a notebook
#: sends, once Zulip took it. `rho.zulip` sets it, so that reactions to the
#: post go to the agent that wrote it.
posted: Optional[Callable[[Dict[str, Any], Dict[str, Any]], Optional[Awaitable[None]]]] = None


async def call(method: str, path: str, *, suggest: Optional[List[str]] = None, **arguments: Any) -> Dict[str, Any]:
    """One call of Zulip's API: `method` and the `path` under `/api/v1/`,
    such as `"messages/42/reactions"`.

    `suggest` gives a channel message from the bot up to 3 suggested
    replies of up to 75 characters, which Roboman chat checks: buttons under
    the message while it is the latest in its topic. A click sends the
    reply's text as the reader's own message in the topic, as if they typed
    it, so it reaches whoever hears the topic."""
    method = method.upper()
    if suggest is not None:
        if (method, path) != ("POST", "messages") or "widget_content" in arguments:
            raise ValueError("suggest is for a POST of messages without widget_content")
        arguments["widget_content"] = {"widget_type": "suggested_replies", "extra_data": {"replies": suggest}}
    encoded = {name: _encode(value) for name, value in arguments.items() if value is not None}
    if method == "GET":
        response = await _client().request(method, f"/api/v1/{path}", params=encoded)
    else:
        response = await _client().request(method, f"/api/v1/{path}", data=encoded)
    reply = _reply(response)
    if method == "POST" and path == "messages" and posted is not None:
        result = posted(arguments, reply)
        if asyncio.iscoroutine(result):
            await result
    return reply


async def upload(name: str, data: bytes) -> Dict[str, Any]:
    """Upload a file. Link it in a message as `[name](url)` with the reply's
    `url`."""
    response = await _client().post("/api/v1/user_uploads", files={"file": (name, data)})
    return _reply(response)


async def download(path: str, *, timeout: float = 300) -> bytes:
    """The bytes of a file uploaded to the organization, by the
    `/user_uploads/...` path a message links."""
    response = await _client().get("/rho/download", params={"path": path}, timeout=timeout)
    if response.status_code != 200:
        _reply(response)
        raise ZulipError({"code": "RHO_DOWNLOAD_FAILED", "msg": f"HTTP {response.status_code}"})
    return response.content


class Events:
    """The host's Zulip events in order, one long poll at a time, from the
    first poll on, as Zulip's event queue gives them: `message`,
    `update_message`, `reaction`, `subscription`, `stream`. `{"type":
    "rho_truncated"}` comes first in a batch when the host lost events
    before it, such as when Zulip dropped its queue."""

    def __init__(self, logger: logging.Logger):
        self.logger = logger
        self._cursor: Optional[str] = None
        self._unreachable = False

    async def poll(self, timeout: float = 20) -> List[dict]:
        """The next events, after at most about `timeout` seconds. Raises
        `ZulipError` when the host refuses the poll. While the host is
        unreachable it says so once and returns nothing after 5 seconds."""
        params = {"timeout": timeout}
        if self._cursor is not None:
            params["cursor"] = self._cursor
        try:
            response = await _client().get("/rho/events", params=params, timeout=timeout + 30)
        except httpx.HTTPError as e:
            # The host may be restarting; say so once, then keep trying.
            if not self._unreachable:
                self.logger.warning(f"The agent host's Zulip server is unreachable: {e}")
                self._unreachable = True
            await asyncio.sleep(5)
            return []
        self._unreachable = False
        reply = _reply(response)
        self._cursor = reply["cursor"]
        events = reply["events"]
        # The host's buffer lost events, or Zulip dropped the host's queue,
        # which the host says with an event of its own: one notice.
        if reply["truncated"] and events[:1] != [{"type": "rho_truncated"}]:
            events = [{"type": "rho_truncated"}, *events]
        return events


def _encode(value: Any) -> str:
    if isinstance(value, str):
        return value
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return str(value)
    return json.dumps(value)


def _reply(response: httpx.Response) -> Dict[str, Any]:
    try:
        reply = response.json()
    except ValueError:
        reply = {"result": "error", "code": "BAD_REQUEST", "msg": f"HTTP {response.status_code}"}
    if response.is_error or reply.get("result") != "success":
        raise ZulipError(reply)
    return reply


# A client per event loop, kept: its pool keeps the host connection open
# between calls. Every notebook of a worker shares this module but runs its
# own loop, which a client's connections belong to.
_clients: "weakref.WeakKeyDictionary[asyncio.AbstractEventLoop, httpx.AsyncClient]" = weakref.WeakKeyDictionary()


def _client() -> httpx.AsyncClient:
    loop = asyncio.get_running_loop()
    client = _clients.get(loop)
    if client is None:
        socket = str(Path(os.environ["RHO_RUNTIME_DIR"]) / "zulip.sock")
        client = _clients[loop] = httpx.AsyncClient(
            transport=httpx.AsyncHTTPTransport(uds=socket), base_url="http://zulip", timeout=120
        )
    return client
