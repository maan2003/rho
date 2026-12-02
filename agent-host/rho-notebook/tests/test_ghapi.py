"""Exercise the pinned upstream ghapi code against an Octo-shaped Unix socket."""
import asyncio
import inspect
import hashlib
import json
import os
import sys
import tempfile
import unittest
from unittest.mock import AsyncMock, Mock, patch
from urllib.parse import parse_qs, urlsplit
from pathlib import Path

from ghapi.all import GhApi
from ghapi.gh_spec import spec


class OctoGhApiTest(unittest.IsolatedAsyncioTestCase):
    def test_selected_spec_matches_complete_pinned_upstream_entries(self):
        # Hash independently selected from upstream 81b28a5325b311e9878a676a57fef801093242f6:
        # selected collaboration, repository/code reads, CI metadata, and the
        # account's notifications list.
        custom = {("pulls", "review_decision"), ("pulls", "set_draft"), ("pulls", "merge_queue_entry")}
        upstream = {**spec, "ops": sorted(
            [o for o in spec["ops"] if (o["group"], o["name"]) not in custom],
            key=lambda o: (o["group"], o["name"]),
        )}
        self.assertEqual(len(spec["ops"]), 138)
        self.assertEqual(len(upstream["ops"]), 135)
        writes = {(op["group"], op["name"]) for op in upstream["ops"] if op["verb"] != "GET"}
        self.assertEqual(len(writes), 43)
        self.assertEqual({name for group, name in writes if group == "issues"},
                         {
                             "create", "update", "create_comment", "update_comment", "delete_comment",
                             "add_assignees", "remove_assignees", "add_labels", "set_labels",
                             "remove_label", "remove_all_labels", "add_blocked_by_dependency",
                             "remove_dependency_blocked_by", "add_sub_issue", "remove_sub_issue",
                             "reprioritize_sub_issue", "add_issue_field_values", "set_issue_field_values",
                             "delete_issue_field_value",
                         })
        self.assertEqual(sum(op["verb"] == "GET" for op in upstream["ops"]), 92)
        canonical = json.dumps(upstream, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
        self.assertEqual(hashlib.sha256(canonical).hexdigest(), "18bd7326898292c0909b259a8fef016d6e479d8f66f5abddbdc69443394fca29")
        self.assertEqual({o["group"] for o in spec["ops"]},
                         {"actions", "activity", "checks", "git", "issues", "pulls", "reactions", "repos", "search"})
        draft = next(o for o in spec["ops"] if (o["group"], o["name"]) == ("pulls", "set_draft"))
        self.assertEqual((draft["verb"], draft["path"], draft["body_params"]),
                         ("PUT", "/repos/{owner}/{repo}/pulls/{pull_number}/draft", ["draft"]))
        self.assertIn("draft", draft["required_params"])


    async def test_notifications_list_is_a_get_of_the_account_inbox(self):
        with patch.dict(os.environ, {"RHO_RUNTIME_DIR": "/unused"}):
            api = GhApi()
            request = AsyncMock(return_value=[])
            api.transport.request = request
            await api.activity.list_notifications_for_authenticated_user(
                all=True, since="2026-12-02T10:00:00Z", headers_={"If-Modified-Since": "Wed, 02 Dec 2026 10:00:00 GMT"})
            (method, url), kwargs = request.call_args
            self.assertEqual((method, url), ("GET", "http://octo/notifications"))
            self.assertEqual(kwargs["params"], {"all": True, "since": "2026-12-02T10:00:00Z"})
            self.assertEqual(kwargs["headers"]["If-Modified-Since"], "Wed, 02 Dec 2026 10:00:00 GMT")
            self.assertFalse(hasattr(api.activity, "mark_thread_as_read"))

    def test_client_has_no_blocking_mode(self):
        for sync in (False, True):
            with self.subTest(sync=sync):
                with self.assertRaisesRegex(TypeError, "sync"):
                    GhApi(sync=sync)
        self.assertTrue(inspect.iscoroutinefunction(GhApi.upload_attachment))
        self.assertTrue(inspect.iscoroutinefunction(GhApi.download_attachment))

    async def test_pr_update_routes_draft_separately_and_returns_refreshed_pr(self):
        from fastcore.all import UNSET

        with patch.dict(os.environ, {"RHO_RUNTIME_DIR": "/unused"}):
            api = GhApi("acme", "widget")
            self.assertIn("draft", inspect.signature(api.pulls.update).parameters)
            request = AsyncMock()
            api.transport.request = request
            for draft in (False, True):
                with self.subTest(draft=draft):
                    request.reset_mock()
                    request.side_effect = [
                        {"draft": draft}, {"number": 17, "draft": draft, "title": "Current"},
                    ]
                    result = await api.pulls.update(17, draft=draft)
                    self.assertEqual((result.number, result.draft, result.title), (17, draft, "Current"))
                    self.assertEqual([c.args for c in request.call_args_list], [
                        ("PUT", "http://octo/repos/acme/widget/pulls/17/draft"),
                        ("GET", "http://octo/repos/acme/widget/pulls/17"),
                    ])
                    self.assertEqual(request.call_args_list[0].kwargs["json"], {"draft": draft})

            request.reset_mock()
            request.side_effect = [
                {"number": 23, "title": "Edited", "draft": True},
                {"draft": False},
                {"number": 23, "title": "Edited", "draft": False},
            ]
            result = await api.pulls.update(
                pull_number=23, owner="other", repo="project",
                title="Edited", body=None, maintainer_can_modify=False,
                draft=True, body_={"draft": False}, headers_={"X-Test": "yes"})
            self.assertEqual((result.number, result.title, result.draft), (23, "Edited", False))
            self.assertEqual([c.args for c in request.call_args_list], [
                ("PATCH", "http://octo/repos/other/project/pulls/23"),
                ("PUT", "http://octo/repos/other/project/pulls/23/draft"),
                ("GET", "http://octo/repos/other/project/pulls/23"),
            ])
            self.assertEqual(request.call_args_list[0].kwargs["json"],
                             {"title": "Edited", "body": None, "maintainer_can_modify": False})
            self.assertEqual(request.call_args_list[1].kwargs["json"], {"draft": False})
            for call in request.call_args_list:
                self.assertEqual(call.kwargs["headers"], {"X-Test": "yes"})

            request.reset_mock()
            request.side_effect = None
            raw = object()
            request.return_value = raw
            self.assertIs(await api.pulls.update(31, draft=False, raw_=True), raw)
            self.assertTrue(request.call_args.kwargs["raw"])
            request.reset_mock()
            await api.pulls.update(31, title="Only metadata", draft=UNSET)
            request.assert_awaited_once()
            self.assertEqual(request.call_args.args, ("PATCH", "http://octo/repos/acme/widget/pulls/31"))
            self.assertEqual(request.call_args.kwargs["json"], {"title": "Only metadata"})

    async def test_pr_update_validates_before_writes_and_stops_on_failure(self):
        with patch.dict(os.environ, {"RHO_RUNTIME_DIR": "/unused"}):
            api = GhApi("acme", "widget")
            request = AsyncMock()
            api.transport.request = request
            for kwargs in (
                {"draft": None}, {"draft": 0}, {"draft": "false"},
                {"draft": False, "stream": True},
                {"draft": False, "title": "Edited", "sttae": "closed"},
                {"body_": {"draft": False, "sttae": "closed"}},
                {"draft": False, "owner": None},
            ):
                with self.subTest(kwargs=kwargs):
                    with self.assertRaises(TypeError):
                        await api.pulls.update(17, **kwargs)
            request.assert_not_called()
            with self.assertRaises(TypeError):
                await api.pulls.update(draft=False)
            request.assert_not_called()

            for failure_at, responses, methods in (
                ("metadata", [RuntimeError("metadata rejected")], ["PATCH"]),
                ("draft", [{"title": "Edited"}, RuntimeError("draft rejected")], ["PATCH", "PUT"]),
            ):
                with self.subTest(failure_at=failure_at):
                    request.reset_mock()
                    request.side_effect = responses
                    with self.assertRaisesRegex(RuntimeError, failure_at + " rejected"):
                        await api.pulls.update(17, title="Edited", draft=False)
                    self.assertEqual([c.args[0] for c in request.call_args_list], methods)

    async def test_pr_merge_methods_preserve_head_sha_and_merge_options(self):
        with patch.dict(os.environ, {"RHO_RUNTIME_DIR": "/unused"}):
            api = GhApi("acme", "widget")
            request = AsyncMock(return_value={"merged": True})
            api.transport.request = request
            for name, kwargs, expected in (
                ("merge", {"sha": "a" * 40, "merge_method": "squash",
                           "commit_title": "Reviewed title", "commit_message": "Reviewed message"},
                 {"sha": "a" * 40, "merge_method": "squash",
                  "commit_title": "Reviewed title", "commit_message": "Reviewed message"}),
                ("merge_async", {"sha": "b" * 40, "merge_method": "rebase", "merge_action": "merge_queue"},
                 {"sha": "b" * 40, "merge_method": "rebase", "merge_action": "merge_queue"}),
            ):
                result = await getattr(api.pulls, name)(17, **kwargs)
                self.assertTrue(result.merged)
                self.assertEqual(request.call_args.args,
                                 ("PUT", "http://octo/repos/acme/widget/pulls/17/" + name.replace("_", "-")))
                self.assertEqual(request.call_args.kwargs["params"], {})
                self.assertEqual(request.call_args.kwargs["json"], expected)
            for name in ("update_branch", "dismiss_review"):
                self.assertFalse(hasattr(api.pulls, name), name)

    async def test_expanded_collaboration_and_code_read_methods(self):
        with patch.dict(os.environ, {"RHO_RUNTIME_DIR": "/unused"}):
            api = GhApi("acme", "widget")
            request = AsyncMock(return_value={"ok": True})
            api.transport.request = request
            for op, args, kwargs, method, path, query, body in (
                (api.repos.get, (), {}, "GET", "/repos/acme/widget", {}, None),
                (api.repos.get_content, ("src/main.rs",), {"ref": "topic/next"},
                 "GET", "/repos/acme/widget/contents/src/main.rs", {"ref": "topic/next"}, None),
                (api.git.get_ref, ("heads/topic",), {},
                 "GET", "/repos/acme/widget/git/ref/heads/topic", {}, None),
                (api.actions.list_workflow_run_artifacts, (23,), {"page": 3},
                 "GET", "/repos/acme/widget/actions/runs/23/artifacts", {"page": 3}, None),
                (api.issues.add_labels, (17,), {"labels": ["bug", "needs review"]},
                 "POST", "/repos/acme/widget/issues/17/labels", {}, {"labels": ["bug", "needs review"]}),
                (api.issues.remove_label, (17, "needs review"), {},
                 "DELETE", "/repos/acme/widget/issues/17/labels/needs%20review", {}, None),
                (api.issues.add_sub_issue, (17,), {"sub_issue_id": 41},
                 "POST", "/repos/acme/widget/issues/17/sub_issues", {}, {"sub_issue_id": 41}),
                (api.issues.add_blocked_by_dependency, (17,), {"issue_id": 43},
                 "POST", "/repos/acme/widget/issues/17/dependencies/blocked_by", {}, {"issue_id": 43}),
                (api.reactions.create_for_pull_request_review_comment, (29,), {"content": "+1"},
                 "POST", "/repos/acme/widget/pulls/comments/29/reactions", {}, {"content": "+1"}),
                (api.reactions.delete_for_issue, (17, 31), {},
                 "DELETE", "/repos/acme/widget/issues/17/reactions/31", {}, None),
                (api.issues.delete_comment, (37,), {},
                 "DELETE", "/repos/acme/widget/issues/comments/37", {}, None),
            ):
                with self.subTest(method=method, path=path):
                    result = await op(*args, **kwargs)
                    self.assertTrue(result.ok)
                    self.assertEqual(request.call_args.args, (method, "http://octo" + path))
                    self.assertEqual(request.call_args.kwargs["params"], query)
                    self.assertEqual(request.call_args.kwargs["json"], body)


    async def test_attachment_upload_uses_repository_id_and_raw_bytes(self):
        with tempfile.TemporaryDirectory() as directory:
            requests = []
            headers_seen = []

            async def serve(reader, writer):
                method, path, _ = (await reader.readline()).decode().split()
                headers = {}
                while line := (await reader.readline()).decode().strip():
                    key, value = line.split(":", 1)
                    headers[key.lower()] = value.strip()
                body = await reader.readexactly(int(headers.get("content-length", 0)))
                requests.append((method, path, body))
                headers_seen.append(headers)
                status, payload = "200 OK", b'{"id": 913, "node_id": "R_acme"}'
                if path == "/repos/other/project":
                    payload = b'{"id": 1701, "node_id": "R_other"}'
                if method == "POST":
                    status, payload = "201 Created", b'{"url":"https://github.com/user-attachments/assets/new"}'
                writer.write(
                    f"HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\n".encode()
                    + f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload
                )
                await writer.drain()
                writer.close()

            image = Path(directory) / "screen & shot.PNG"
            video = Path(directory) / "clip.mov"
            image.write_bytes(b"\x89PNG\r\n\x1a\n\x00\xffbinary\x00")
            video.write_bytes(b"\x00\x00\x00\x18ftypqt  \x00\xff")
            server = await asyncio.start_unix_server(serve, directory + "/octo.sock")
            try:
                with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}):
                    async with server:
                        api = GhApi("acme", "widget")
                        for path, overrides in (
                            (image, {}),
                            (video, {"owner": "other", "repo": "project"}),
                        ):
                            result = await api.upload_attachment(path, **overrides)
                            self.assertEqual(result.url, "https://github.com/user-attachments/assets/new")
                        self.assertEqual(len(requests), 4)  # No comment creation/body update.
                        self.assertEqual(requests[0], ("GET", "/repos/acme/widget", b""))
                        self.assertEqual(requests[2], ("GET", "/repos/other/project", b""))
                        for index, name, mime, repository_id, expected in (
                            (1, "screen & shot.PNG", "image/png", "913", b"\x89PNG\r\n\x1a\n\x00\xffbinary\x00"),
                            (3, "clip.mov", "video/quicktime", "1701", b"\x00\x00\x00\x18ftypqt  \x00\xff"),
                        ):
                            method, path, body = requests[index]
                            url = urlsplit(path)
                            self.assertEqual((method, url.path), ("POST", "/user-attachments/assets"))
                            self.assertEqual(parse_qs(url.query), {
                                "name": [name], "content_type": [mime], "repository_id": [repository_id],
                            })
                            self.assertEqual(body, expected)
                            self.assertEqual(headers_seen[index]["content-type"], "application/octet-stream")
                            self.assertEqual(headers_seen[index]["host"], "octo")
                            self.assertNotIn("authorization", headers_seen[index])
                            self.assertNotIn("cookie", headers_seen[index])
            finally:
                server.close()
                await server.wait_closed()

    async def test_attachment_file_validation_and_upstream_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            unsupported = root / "log.txt"
            unsupported.write_text("log")
            empty = root / "empty.png"
            empty.touch()
            folder = root / "folder.png"
            folder.mkdir()
            fifo = root / "pipe.png"
            os.mkfifo(fifo)
            with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}):
                api = GhApi("acme", "widget")
                request = AsyncMock()
                api.transport.request = request
                for path in (unsupported, empty, folder, fifo):
                    with self.subTest(path=path.name):
                        with self.assertRaises(ValueError):
                            await api.upload_attachment(path)
                with self.assertRaises(FileNotFoundError):
                    await api.upload_attachment(root / "missing.png")
                # Inclusive size limits: a plausible >= implementation must fail.
                for name, limit in (("large.svg", 10 * 1024 * 1024),
                                    ("large.webm", 100 * 1024 * 1024)):
                    path = root / name
                    with path.open("wb") as file:
                        file.truncate(limit + 1)
                    with self.assertRaises(ValueError):
                        await api.upload_attachment(path)
                    with path.open("wb") as file:
                        file.truncate(limit)
                    # Avoid allocating the large test payload; the real binary path is tested above.
                    with patch.object(Path, "read_bytes", return_value=b"boundary bytes") as read:
                        request.side_effect = [dict(id=913), RuntimeError("upstream rejected upload")]
                        with self.assertRaisesRegex(RuntimeError, "upstream rejected upload"):
                            await api.upload_attachment(path)
                        read.assert_called_once()
                    self.assertEqual(request.call_count, 2)
                    request.reset_mock()
                request.assert_not_called()

    async def test_attachment_download_writes_octo_bytes_to_a_new_file(self):
        payload = b"\x1f\x8b\x08\x00\xff{\"not\": \"json\"}\x00"
        with tempfile.TemporaryDirectory() as directory:
            requests = []

            async def serve(reader, writer):
                method, path, _ = (await reader.readline()).decode().split()
                headers = {}
                while line := (await reader.readline()).decode().strip():
                    key, value = line.split(":", 1)
                    headers[key.lower()] = value.strip()
                requests.append((method, path, headers))
                status, body, kind = "200 OK", payload, "application/octet-stream"
                if "/files/2/" in path:
                    status, body, kind = "404 Not Found", b'{"message":"Attachment not found"}', "application/json"
                elif "/files/3/" in path:
                    body = b""
                writer.write(
                    f"HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: {kind}\r\n".encode()
                    + f"Content-Length: {len(body)}\r\n\r\n".encode() + body
                )
                await writer.drain()
                writer.close()

            root = Path(directory)
            server = await asyncio.start_unix_server(serve, directory + "/octo.sock")
            try:
                with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}):
                    async with server:
                        api = GhApi()
                        for url, octo_path in (
                            ("https://github.com/user-attachments/files/25453870/incident%20log.tar.gz",
                             "/user-attachments/files/25453870/incident%20log.tar.gz"),
                            ("https://github.com/user-attachments/assets/8a3e9b6a-93a6-4cf7-ad47-96f3fa0e85d0",
                             "/user-attachments/assets/8a3e9b6a-93a6-4cf7-ad47-96f3fa0e85d0"),
                        ):
                            dest = root / octo_path.rsplit("/", 1)[1]
                            self.assertEqual(await api.download_attachment(url, str(dest)), dest)
                            self.assertEqual(dest.read_bytes(), payload)
                            method, path, headers = requests[-1]
                            self.assertEqual((method, path), ("GET", octo_path))
                            self.assertEqual(headers["host"], "octo")
                            self.assertNotIn("authorization", headers)
                            # An existing file is never overwritten.
                            dest.write_bytes(b"mine")
                            with self.assertRaises(FileExistsError):
                                await api.download_attachment(url, dest)
                            self.assertEqual(dest.read_bytes(), b"mine")
                        empty = root / "empty.txt"
                        await api.download_attachment("https://github.com/user-attachments/files/3/e.txt", empty)
                        self.assertEqual(empty.read_bytes(), b"")
                        missing = root / "missing.txt"
                        with self.assertRaisesRegex(Exception, "Attachment not found"):
                            await api.download_attachment("https://github.com/user-attachments/files/2/m.txt", missing)
                        self.assertFalse(missing.exists())
                        sent = len(requests)
                        for url in (
                            "http://github.com/user-attachments/files/1/a.txt",
                            "https://api.github.com/user-attachments/files/1/a.txt",
                            "https://github.com.evil.example/user-attachments/files/1/a.txt",
                            "https://user@github.com/user-attachments/files/1/a.txt",
                            "https://github.com/user-attachments/files/1/a.txt?token=1",
                            "https://github.com/user-attachments/files/1/a.txt#x",
                            "https://github.com/user-attachments/other/1/a.txt",
                            "https://github.com/octocat/hello-world/files/1/a.txt",
                            "/user-attachments/files/1/a.txt",
                        ):
                            with self.subTest(url=url), self.assertRaises(ValueError):
                                await api.download_attachment(url, root / "never")
                        self.assertEqual(len(requests), sent)
                        self.assertFalse((root / "never").exists())
            finally:
                server.close()
                await server.wait_closed()

    async def test_required_parameters_are_checked_after_binding_and_mapping_overrides(self):
        from fastcore.all import UNSET
        from ghapi.core import _gh_override

        with patch.dict(os.environ, {"RHO_RUNTIME_DIR": "/unused"}):
            api = GhApi("acme", "widget")
            no_owner = GhApi(repo="widget")
            request = AsyncMock(return_value={"number": 42})
            api.transport.request = no_owner.transport.request = request

            for op, args, kwargs, missing in (
                (no_owner.pulls.list, (), {}, "owner"),
                (no_owner.pulls.list, (), {"owner": UNSET}, "owner"),
                (api.pulls.get, (), {}, "pull_number"),
                (api.pulls.get, (), {"pull_number": None}, "pull_number"),
                (api.pulls.get, (17,), {"owner": None}, "owner"),
                (api.search.repos, (), {}, "q"),
                (api.pulls.set_draft, (17,), {}, "draft"),
                (api.search.repos, (), {"query_": {"q": UNSET}}, "q"),
                (api.issues.update_comment, (7,), {}, "body"),
                (api.issues.update_comment, (7,), {"body": UNSET}, "body"),
                (api.issues.update_comment, (7,), {"body": "direct", "body_": {"body": UNSET}}, "body"),
            ):
                with self.subTest(missing=missing, kwargs=kwargs):
                    with self.assertRaisesRegex(TypeError, missing):
                        await op(*args, **kwargs)
            request.assert_not_called()

            await api.pulls.get(17, owner=UNSET)
            self.assertEqual(request.call_args.args, ("GET", "http://octo/repos/acme/widget/pulls/17"))
            await no_owner.pulls.list(owner="explicit")
            self.assertEqual(request.call_args.args, ("GET", "http://octo/repos/explicit/widget/pulls"))
            token = _gh_override.set({"owner": "live"})
            try:
                await no_owner.pulls.get(23)
                self.assertEqual(request.call_args.args, ("GET", "http://octo/repos/live/widget/pulls/23"))
            finally:
                _gh_override.reset(token)
            await api.search.repos("stars:>7")
            self.assertEqual(request.call_args.kwargs["params"], {"q": "stars:>7"})
            await api.search.repos(q="direct", query_={"q": "mapped"})
            self.assertEqual(request.call_args.kwargs["params"], {"q": "mapped"})
            await api.issues.update_comment(7, "positional")
            self.assertEqual(request.call_args.kwargs["json"], {"body": "positional"})
            await api.issues.update_comment(7, body_={"body": "mapped"})
            self.assertEqual(request.call_args.kwargs["json"], {"body": "mapped"})
            await api.pulls.create(head="topic", base="main", issue=7, title=UNSET)
            self.assertEqual(request.call_args.kwargs["json"],
                             {"head": "topic", "base": "main", "issue": 7})
            await api.pulls.update(7, body=UNSET, maintainer_can_modify=False)
            self.assertEqual(request.call_args.kwargs["json"], {"maintainer_can_modify": False})
            await api.pulls.update(7, body=None)
            self.assertEqual(request.call_args.kwargs["json"], {"body": None})
            await api.issues.update_comment(7, body=None)
            self.assertEqual(request.call_args.kwargs["json"], {"body": None})
            await api.search.repos(query_={"q": None})
            self.assertEqual(request.call_args.kwargs["params"], {"q": None})


    async def test_operation_keywords_and_mapping_fields_are_strict(self):
        with patch.dict(os.environ, {"RHO_RUNTIME_DIR": "/unused"}):
            api = GhApi("acme", "widget")
            request = AsyncMock(return_value={"number": 42})
            api.transport.request = request

            for kwargs in (
                {"sttae": "all"}, {"query": {"state": "all"}},
                {"query_": {"sttae": "all"}}, {"body_": {"state": "closed"}},
                {"media": b"not an upload"}, {"media_type": "text/plain"}, {"content_": b"data"},
                {"query_": None}, {"body_": [("body", "reply")]},
            ):
                with self.subTest(kwargs=kwargs):
                    with self.assertRaises(TypeError):
                        await api.pulls.list(**kwargs)
            for kwargs in (
                {"unexpected": 1}, {"body_": {"boddy": "reply"}},
                {"body_": {"body": "reply", "owner": "other"}},
                {"query_": {"body": "reply"}},
            ):
                with self.subTest(kwargs=kwargs):
                    with self.assertRaises(TypeError):
                        await api.issues.update_comment(7, **kwargs)
            request.assert_not_called()
            for name in ("create_label", "create_milestone", "approve_suggestion", "lock", "pin_comment"):
                self.assertFalse(hasattr(api.issues, name), name)

            self.assertEqual(inspect.signature(api.pulls.list).parameters["sort"].default, "created")
            self.assertEqual(inspect.signature(api.search.repos).parameters["order"].default, "desc")
            result = await api.pulls.list(owner="other", repo="repo", state="closed",
                                  query_={"page": 3}, headers_={"X-Test": "yes"}, raw_=True)
            self.assertEqual(result.number, 42)
            self.assertEqual(request.call_args.args, ("GET", "http://octo/repos/other/repo/pulls"))
            self.assertEqual(request.call_args.kwargs, {
                "headers": {"X-Test": "yes"}, "params": {"state": "closed", "page": 3},
                "json": None, "raw": True,
            })
            await api.issues.update_comment(7, body_={"body": "edited"})
            self.assertEqual(request.call_args.args, ("PATCH", "http://octo/repos/acme/widget/issues/comments/7"))
            self.assertEqual(request.call_args.kwargs["json"], {"body": "edited"})
            await api.pulls.list()
            self.assertEqual(request.call_args.kwargs["params"], {})
            count = request.call_count
            with self.assertRaises(TypeError):
                await api.pulls.list(raw_=True, stream=True)
            self.assertEqual(request.call_count, count)
            async def events(*args, **kwargs):
                yield {"id": 99}
            api.transport.stream = Mock(side_effect=events)
            result = await api.pulls.list(state="open", stream=True)
            self.assertEqual([event.id async for event in result], [99])
            self.assertEqual(api.transport.stream.call_args.args,
                             ("GET", "http://octo/repos/acme/widget/pulls"))
            self.assertEqual(api.transport.stream.call_args.kwargs["params"], {"state": "open"})
            self.assertEqual(request.call_count, count)

    async def test_issue_pr_review_and_search_workflow_routes(self):
        with tempfile.TemporaryDirectory() as directory:
            requests = []
            headers_seen = []

            async def serve(reader, writer):
                method, path, _ = (await reader.readline()).decode().split()
                headers = {}
                while line := (await reader.readline()).decode().strip():
                    key, value = line.split(":", 1)
                    headers[key.lower()] = value.strip()
                body = await reader.readexactly(int(headers.get("content-length", 0)))
                requests.append((method, path, json.loads(body) if body else None))
                headers_seen.append(headers)
                content_type = "application/json"
                payload = b'{"id": 42, "items": [{"number": 7}]}'
                if headers.get("accept") == "application/vnd.github.diff":
                    content_type, payload = "application/vnd.github.diff", b"diff --git a/file b/file\n"
                writer.write(
                    f"HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n".encode()
                    + f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload
                )
                await writer.drain()
                writer.close()

            server = await asyncio.start_unix_server(serve, directory + "/octo.sock")
            try:
                with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}):
                    async with server:
                        api = GhApi("acme", "widget")

                        self.assertEqual((await api.issues.get_comment(19)).id, 42)
                        await api.issues.update_comment(19, body="edited")
                        await api.pulls.get_review_comment(23)
                        await api.pulls.update_review_comment(23, body="review edited")
                        await api.issues.create(title="New issue", body="Details",
                                     assignee="alice", milestone=4, labels=["bug", "ui"],
                                     assignees=["alice", "bob"], issue_field_values={"priority": "High"},
                                     type="Bug", parent_issue_id=31)
                        await api.issues.update(7, title="Changed", body="New details",
                                     assignee="carol", state="closed", state_reason="duplicate",
                                     duplicate_issue_id=9, milestone=None, type=None,
                                     labels=[], assignees=["carol"], issue_field_values={"priority": "Low"})
                        await api.issues.update(7, body_={"milestone": None, "type": None})
                        await api.issues.update(7, body="No milestone or type change")
                        found = await api.search.issues_and_pull_requests(
                            'repo:acme/widget is:pr label:"needs review" foo+bar',
                            sort="updated", order="asc", per_page=7, page=3,
                            advanced_search=True, search_type="lexical")
                        self.assertEqual(found["items"][0].number, 7)
                        await api.search.repos("language:Rust stars:>20",
                                     sort="stars", order="desc", per_page=11, page=2)
                        self.assertEqual(requests[:8], [
                            ("GET", "/repos/acme/widget/issues/comments/19", None),
                            ("PATCH", "/repos/acme/widget/issues/comments/19", {"body": "edited"}),
                            ("GET", "/repos/acme/widget/pulls/comments/23", None),
                            ("PATCH", "/repos/acme/widget/pulls/comments/23", {"body": "review edited"}),
                            ("POST", "/repos/acme/widget/issues", {
                                "title": "New issue", "body": "Details", "assignee": "alice",
                                "milestone": 4, "labels": ["bug", "ui"], "assignees": ["alice", "bob"],
                                "issue_field_values": {"priority": "High"}, "type": "Bug", "parent_issue_id": 31,
                            }),
                            ("PATCH", "/repos/acme/widget/issues/7", {
                                "title": "Changed", "body": "New details", "assignee": "carol",
                                "state": "closed", "state_reason": "duplicate", "duplicate_issue_id": 9,
                                "milestone": None, "type": None, "labels": [], "assignees": ["carol"],
                                "issue_field_values": {"priority": "Low"},
                            }),
                            ("PATCH", "/repos/acme/widget/issues/7", {"milestone": None, "type": None}),
                            ("PATCH", "/repos/acme/widget/issues/7", {"body": "No milestone or type change"}),
                        ])
                        self.assertEqual(urlsplit(requests[8][1]).path, "/search/issues")
                        self.assertEqual(parse_qs(urlsplit(requests[8][1]).query), {
                            "q": ['repo:acme/widget is:pr label:"needs review" foo+bar'],
                            "sort": ["updated"], "order": ["asc"], "per_page": ["7"], "page": ["3"],
                            "advanced_search": ["true"], "search_type": ["lexical"],
                        })
                        self.assertEqual(urlsplit(requests[9][1]).path, "/search/repositories")
                        self.assertEqual(parse_qs(urlsplit(requests[9][1]).query), {
                            "q": ["language:Rust stars:>20"], "sort": ["stars"], "order": ["desc"],
                            "per_page": ["11"], "page": ["2"],
                        })
                        self.assertEqual(requests[8][0::2], ("GET", None))
                        self.assertEqual(requests[9][0::2], ("GET", None))
                        await api.issues.update(7, assignees=["alice", "bob"],
                                     labels=["bug", "UI"], milestone=41)
                        await api.pulls.request_reviewers(17,
                                     reviewers=["alice"], team_reviewers=["maintainers"])
                        self.assertIn("comments", inspect.signature(api.pulls.create_review).parameters)
                        await api.pulls.create_review(17, body="Reviewed", event="COMMENT",
                                     comments=[{"path": "src/lib.rs", "line": 5, "body": "Check this"}])
                        await api.pulls.update_review(17, 29, body="Edited review")
                        await api.pulls.submit_review(17, 29, event="APPROVE", body="Approved")
                        await api.pulls.set_draft(17, draft=True)
                        await api.pulls.set_draft(17, body_={"draft": False})
                        self.assertEqual(requests[10:], [
                            ("PATCH", "/repos/acme/widget/issues/7", {
                                "assignees": ["alice", "bob"], "labels": ["bug", "UI"], "milestone": 41,
                            }),
                            ("POST", "/repos/acme/widget/pulls/17/requested_reviewers", {
                                "reviewers": ["alice"], "team_reviewers": ["maintainers"],
                            }),
                            ("POST", "/repos/acme/widget/pulls/17/reviews", {
                                "body": "Reviewed", "event": "COMMENT",
                                "comments": [{"path": "src/lib.rs", "line": 5, "body": "Check this"}],
                            }),
                            ("PUT", "/repos/acme/widget/pulls/17/reviews/29", {"body": "Edited review"}),
                            ("POST", "/repos/acme/widget/pulls/17/reviews/29/events", {
                                "event": "APPROVE", "body": "Approved",
                            }),
                            ("PUT", "/repos/acme/widget/pulls/17/draft", {"draft": True}),
                            ("PUT", "/repos/acme/widget/pulls/17/draft", {"draft": False}),
                        ])
                        updated = await api.pulls.update(23, title="Ready PR", draft=False)
                        self.assertEqual(updated.id, 42)
                        self.assertEqual(requests[-3:], [
                            ("PATCH", "/repos/acme/widget/pulls/23", {"title": "Ready PR"}),
                            ("PUT", "/repos/acme/widget/pulls/23/draft", {"draft": False}),
                            ("GET", "/repos/acme/widget/pulls/23", None),
                        ])
                        diff = await api.pulls.get(17,
                                            headers_={"Accept": "application/vnd.github.diff"})
                        self.assertEqual(diff, "diff --git a/file b/file\n")
                        raw = await api.pulls.get(17, raw_=True,
                                           headers_={"Accept": "application/vnd.github.diff"})
                        self.assertEqual(raw.status_code, 200)
                        self.assertEqual(raw.content, b"diff --git a/file b/file\n")
                        self.assertEqual(requests[-1], ("GET", "/repos/acme/widget/pulls/17", None))
                        self.assertTrue(all("authorization" not in h for h in headers_seen))
                        await api.transport.aclose()
            finally:
                server.close()
                await server.wait_closed()

    async def test_requests_and_complete_pr_status(self):
        with tempfile.TemporaryDirectory() as directory:
            requests = []

            async def serve(reader, writer):
                method, path, _ = (await reader.readline()).decode().split()
                headers = {}
                while line := (await reader.readline()).decode().strip():
                    key, value = line.split(":", 1)
                    headers[key.lower()] = value.strip()
                body = await reader.readexactly(int(headers.get("content-length", 0)))
                requests.append((method, path, headers, body))
                status = "200 OK"
                if path.endswith("/pulls/17"):
                    result = {"head": {"sha": "a" * 40}}
                elif path.endswith("/status"):
                    result = {"state": "pending", "statuses": [{"context": "legacy", "state": "success"}]}
                elif "/check-runs?" in path:
                    def run(i, conclusion):
                        return {"id": i, "name": f"check-{i}", "status": "completed",
                                "conclusion": conclusion, "started_at": None, "completed_at": None}
                    page = path.rsplit("page=", 1)[-1]
                    result = {"total_count": 101,
                              "check_runs": ([run(i, "success") for i in range(100)]
                                             if page == "1" else [run(100, "failure")])}
                elif "/issues?" in path:
                    result = [{"number": 42}]
                else:
                    result = {"number": 18, "draft": json.loads(body).get("draft", False)} if method == "POST" else {"number": 18}
                payload = json.dumps(result).encode()
                writer.write(f"HTTP/1.1 {status}\r\nContent-Type: application/json\r\n"
                             f"X-RateLimit-Remaining: 4900\r\nX-RateLimit-Limit: 5000\r\n"
                             f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload)
                await writer.drain()
                writer.close()

            server = await asyncio.start_unix_server(serve, directory + "/octo.sock")
            try:
                with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}):
                    async with server:
                        limits = []
                        api = GhApi("acme", "widget", limit_cb=lambda remaining, quota: limits.append((remaining, quota)))
                        issues = await api.issues.list_for_repo(state="open", per_page=20)
                        status = await api.pr_status(17)
                        draft = await api.pulls.create(head="fix", base="main", title="Fix", draft=True)
                        self.assertEqual(limits, [(4900, 5000)])
                        self.assertEqual(issues[0].number, 42)
                        self.assertEqual(draft.number, 18)
                        self.assertEqual(status.state, "pending")
                        self.assertEqual(len(status.check_runs), 101)
                        self.assertIn("**failure**", repr(status))
                        self.assertEqual(json.loads(requests[-1][3])["draft"], True)
                        self.assertTrue(all("authorization" not in headers for _, _, headers, _ in requests))
                        self.assertEqual(requests[3][1].rsplit("page=", 1)[-1], "1")
                        self.assertEqual(requests[4][1].rsplit("page=", 1)[-1], "2")
                        normal = await api.pulls.create(head="fix", base="main", title="Fix", draft=False)
                        self.assertIs(normal.draft, False)
                        self.assertIs(json.loads(requests[-1][3])["draft"], False)
                        implicit = await api.pulls.create(head="fix", base="main", title="Fix")
                        self.assertIs(implicit.draft, False)
                        self.assertNotIn("draft", json.loads(requests[-1][3]))
                        branch_status = await api.check_status("heads/rho/fix")
                        self.assertEqual(len(branch_status.check_runs), 101)
                        self.assertIn("**failure**", repr(branch_status))
                        self.assertIn("/commits/heads/rho/fix/status", requests[-3][1])
                        self.assertIn("/commits/heads/rho/fix/check-runs", requests[-2][1])
                        with self.assertRaises(ValueError):
                            api("https://api.github.com/repos/acme/widget/issues")
                        with self.assertRaises(TypeError):
                            GhApi(token="not-a-host-credential")
            finally:
                server.close()
                await server.wait_closed()

    async def test_complete_upstream_parameters_are_forwarded(self):
        with tempfile.TemporaryDirectory() as directory:
            requests = []

            async def serve(reader, writer):
                method, path, _ = (await reader.readline()).decode().split()
                headers = {}
                while line := (await reader.readline()).decode().strip():
                    key, value = line.split(":", 1)
                    headers[key.lower()] = value.strip()
                body = await reader.readexactly(int(headers.get("content-length", 0)))
                requests.append((method, path, json.loads(body) if body else None))
                payload = b'{"number": 42}'
                writer.write(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                    + f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload
                )
                await writer.drain()
                writer.close()

            server = await asyncio.start_unix_server(serve, directory + "/octo.sock")
            try:
                with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}):
                    async with server:
                        api = GhApi("acme", "widget")
                        self.assertEqual(inspect.signature(api.pulls.list).parameters["sort"].default,
                                         "created")
                        self.assertEqual(inspect.signature(api.checks.list_for_ref).parameters["filter"].default,
                                         "latest")
                        await api.pulls.list(state="closed", head="alice:rho/fix", base="release/next",
                                             sort="updated", direction="asc", per_page=7, page=2)
                        await api.pulls.list(query_={"sort": "updated", "direction": "desc"})
                        await api.issues.list_for_repo(
                            milestone="none", state="closed", assignee="alice", type="Bug",
                            creator="bob", mentioned="carol", issue_field_values="priority:Urgent",
                            labels="bug,ui", sort="updated", direction="asc",
                            since="2026-09-01T12:34:56Z", per_page=9, page=3,
                        )
                        await api.checks.list_for_ref("a"*40, check_name="unit tests",
                                                     status="completed", filter="all",
                                                     app_id=23, per_page=99, page=2)
                        await api.repos.get_combined_status_for_ref("a"*40, per_page=7, page=3)
                        await api.actions.list_workflow_runs_for_repo(
                            actor="alice", branch="release/next", event="pull_request", status="failure",
                            created="2026-09-01..2026-09-29", exclude_pull_requests=False,
                            check_suite_id=17, head_sha="a"*40, per_page=11, page=2,
                        )
                        await api.actions.get_workflow_run(11, exclude_pull_requests=True)
                        await api.pulls.create(head="rho/fix", head_repo="other-widgets",
                                               base="main", issue=19)
                        await api.pulls.update(42, state="closed", maintainer_can_modify=False)
                        await api.pulls.update(42, state="open", maintainer_can_modify=True)
                        await api.repos.get_combined_status_for_ref("main")
                        await api.checks.list_for_ref("heads/rho/fix")
                        await api.repos.get_combined_status_for_ref("tags/release/v1.2+rc")
                        await api.checks.list_for_ref("rho/修正")
                        await api.repos.get_combined_status_for_ref("rho/50%complete")
                        await api.checks.list_for_ref("rho/fix%2Fother")
            finally:
                server.close()
                await server.wait_closed()

            expected_queries = [
                {"state": ["closed"], "head": ["alice:rho/fix"], "base": ["release/next"],
                 "sort": ["updated"], "direction": ["asc"], "per_page": ["7"], "page": ["2"]},
                {"sort": ["updated"], "direction": ["desc"]},
                {"milestone": ["none"], "state": ["closed"], "assignee": ["alice"], "type": ["Bug"],
                 "creator": ["bob"], "mentioned": ["carol"], "issue_field_values": ["priority:Urgent"],
                 "labels": ["bug,ui"], "sort": ["updated"], "direction": ["asc"],
                 "since": ["2026-09-01T12:34:56Z"], "per_page": ["9"], "page": ["3"]},
                {"check_name": ["unit tests"], "status": ["completed"], "filter": ["all"],
                 "app_id": ["23"], "per_page": ["99"], "page": ["2"]},
                {"per_page": ["7"], "page": ["3"]},
                {"actor": ["alice"], "branch": ["release/next"], "event": ["pull_request"],
                 "status": ["failure"], "created": ["2026-09-01..2026-09-29"],
                 "exclude_pull_requests": ["false"], "check_suite_id": ["17"], "head_sha": ["a"*40],
                 "per_page": ["11"], "page": ["2"]},
                {"exclude_pull_requests": ["true"]},
            ]
            self.assertEqual(len(requests), 16)
            for (_, path, body), expected in zip(requests, expected_queries):
                self.assertEqual(parse_qs(urlsplit(path).query), expected)
                self.assertIsNone(body)
            self.assertEqual(requests[7], ("POST", "/repos/acme/widget/pulls", {
                "head": "rho/fix", "head_repo": "other-widgets", "base": "main", "issue": 19,
            }))
            self.assertEqual(requests[8], ("PATCH", "/repos/acme/widget/pulls/42", {
                "state": "closed", "maintainer_can_modify": False,
            }))
            self.assertEqual(requests[9], ("PATCH", "/repos/acme/widget/pulls/42", {
                "state": "open", "maintainer_can_modify": True,
            }))
            self.assertEqual([path for _, path, _ in requests[10:]], [
                "/repos/acme/widget/commits/main/status",
                "/repos/acme/widget/commits/heads/rho/fix/check-runs",
                "/repos/acme/widget/commits/tags/release/v1.2%2Brc/status",
                "/repos/acme/widget/commits/rho/%E4%BF%AE%E6%AD%A3/check-runs",
                "/repos/acme/widget/commits/rho/50%25complete/status",
                "/repos/acme/widget/commits/rho/fix%252Fother/check-runs",
            ])

    async def test_edit_and_feedback_methods_use_selected_paths_and_bodies(self):
        with tempfile.TemporaryDirectory() as directory:
            requests = []

            async def serve(reader, writer):
                method, path, _ = (await reader.readline()).decode().split()
                headers = {}
                while line := (await reader.readline()).decode().strip():
                    key, value = line.split(":", 1)
                    headers[key.lower()] = value.strip()
                body = await reader.readexactly(int(headers.get("content-length", 0)))
                requests.append((method, path, json.loads(body) if body else None))
                result = ({"review_decision": "APPROVED"} if path.endswith("/review-decision")
                          else {"merge_queue_entry": {"state": "QUEUED", "position": 2}}
                          if path.endswith("/merge-queue-entry")
                          else [{"id": 7}] if method == "GET" else {"id": 8})
                payload = json.dumps(result).encode()
                writer.write(
                    f"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                    f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload
                )
                await writer.drain()
                writer.close()

            server = await asyncio.start_unix_server(serve, directory + "/octo.sock")
            try:
                with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}):
                    async with server:
                        api = GhApi("acme", "widget")
                        await api.pulls.update(17, title="New title", body="New description")
                        await api.pulls.update(17, base="release/next")
                        self.assertEqual((await api.pulls.review_decision(17)).review_decision, "APPROVED")
                        entry = (await api.pulls.merge_queue_entry(17, owner="other")).merge_queue_entry
                        self.assertEqual((entry.state, entry.position), ("QUEUED", 2))
                        await api.issues.list_comments(17, page=2, per_page=5)
                        await api.pulls.list_reviews(17, page=3)
                        await api.pulls.list_review_comments(17, page=4)
                        await api.issues.create_comment(17, body="General reply")
                        await api.pulls.create_reply_for_review_comment(
                            17, 99, body="Inline reply"
                        )
            finally:
                server.close()
                await server.wait_closed()
            self.assertEqual(
                requests,
                [
                    ("PATCH", "/repos/acme/widget/pulls/17", {
                        "title": "New title", "body": "New description"
                    }),
                    ("PATCH", "/repos/acme/widget/pulls/17", {"base": "release/next"}),
                    ("GET", "/repos/acme/widget/pulls/17/review-decision", None),
                    ("GET", "/repos/other/widget/pulls/17/merge-queue-entry", None),
                    ("GET", "/repos/acme/widget/issues/17/comments?page=2&per_page=5", None),
                    ("GET", "/repos/acme/widget/pulls/17/reviews?page=3", None),
                    ("GET", "/repos/acme/widget/pulls/17/comments?page=4", None),
                    ("POST", "/repos/acme/widget/issues/17/comments", {"body": "General reply"}),
                    ("POST", "/repos/acme/widget/pulls/17/comments/99/replies", {"body": "Inline reply"}),
                ],
            )

    async def test_actions_inspection_logs_reruns_and_dispatch(self):
        with tempfile.TemporaryDirectory() as directory:
            requests = []

            async def serve(reader, writer):
                method, path, _ = (await reader.readline()).decode().split()
                headers = {}
                while line := (await reader.readline()).decode().strip():
                    key, value = line.split(":", 1)
                    headers[key.lower()] = value.strip()
                body = await reader.readexactly(int(headers.get("content-length", 0)))
                requests.append((method, path, json.loads(body) if body else None, headers))
                if path.endswith("/logs"):
                    content_type = "text/plain" if "/jobs/" in path else "application/zip"
                    payload = b"failure at step 3\n" if "/jobs/" in path else b"PK\x03\x04archive"
                    status = "200 OK"
                elif method == "POST":
                    content_type, payload, status = "application/json", b"", "201 Created"
                else:
                    content_type, payload, status = "application/json", b'{"id": 9}', "200 OK"
                writer.write(
                    f"HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n"
                    f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload
                )
                await writer.drain()
                writer.close()

            server = await asyncio.start_unix_server(serve, directory + "/octo.sock")
            try:
                with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}):
                    async with server:
                        api = GhApi("acme", "widget")
                        await api.pulls.list_files(17, per_page=20)
                        await api.checks.get(7)
                        await api.checks.list_annotations(7, page=2)
                        await api.actions.list_workflow_runs_for_repo(head_sha="a"*40, page=3)
                        await api.actions.get_workflow_run(11)
                        await api.actions.list_jobs_for_workflow_run(11, filter="all")
                        await api.actions.get_job_for_workflow_run(12)
                        self.assertEqual(await api.actions.download_job_logs_for_workflow_run(12),
                                         "failure at step 3\n")
                        self.assertEqual(await api.actions.download_workflow_run_logs(11),
                                         b"PK\x03\x04archive")
                        await api.actions.re_run_workflow(11, enable_debug_logging=True)
                        await api.actions.re_run_workflow_failed_jobs(11)
                        await api.actions.re_run_job_for_workflow_run(12, enable_debugger=True)
                        await api.actions.create_workflow_dispatch(
                            "release-edge.yml", ref="rho/topic", inputs={"flavor": "debug"})
            finally:
                server.close()
                await server.wait_closed()
            self.assertEqual(
                [(method, path, body) for method, path, body, _ in requests],
                [
                    ("GET", "/repos/acme/widget/pulls/17/files?per_page=20", None),
                    ("GET", "/repos/acme/widget/check-runs/7", None),
                    ("GET", "/repos/acme/widget/check-runs/7/annotations?page=2", None),
                    ("GET", "/repos/acme/widget/actions/runs?head_sha="+"a"*40+"&page=3", None),
                    ("GET", "/repos/acme/widget/actions/runs/11", None),
                    ("GET", "/repos/acme/widget/actions/runs/11/jobs?filter=all", None),
                    ("GET", "/repos/acme/widget/actions/jobs/12", None),
                    ("GET", "/repos/acme/widget/actions/jobs/12/logs", None),
                    ("GET", "/repos/acme/widget/actions/runs/11/logs", None),
                    ("POST", "/repos/acme/widget/actions/runs/11/rerun", {"enable_debug_logging": True}),
                    ("POST", "/repos/acme/widget/actions/runs/11/rerun-failed-jobs", {}),
                    ("POST", "/repos/acme/widget/actions/jobs/12/rerun", {"enable_debugger": True}),
                    ("POST", "/repos/acme/widget/actions/workflows/release-edge.yml/dispatches",
                     {"ref": "rho/topic", "inputs": {"flavor": "debug"}}),
                ],
            )
            self.assertTrue(all("authorization" not in headers for _, _, _, headers in requests))

    async def test_agent_header_from_notebook_context_and_environment(self):
        with tempfile.TemporaryDirectory() as directory:
            seen = []

            async def serve(reader, writer):
                method, path, _ = (await reader.readline()).decode().split()
                headers = {}
                while line := (await reader.readline()).decode().strip():
                    key, value = line.split(":", 1)
                    headers[key.lower()] = value.strip()
                length = int(headers.get("content-length", 0))
                if length:
                    await reader.readexactly(length)
                seen.append((method, path, headers.get("x-rho-agent")))
                payload = b'{"merged": true}'
                writer.write(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                    + f"Content-Length: {len(payload)}\r\n\r\n".encode()
                    + payload
                )
                await writer.drain()
                writer.close()

            server = await asyncio.start_unix_server(serve, directory + "/octo.sock")
            try:
                async with server:
                    # Neither _rho nor RHO_AGENT_ID: header omitted.
                    with patch.dict(os.environ, {"RHO_RUNTIME_DIR": directory}, clear=False):
                        os.environ.pop("RHO_AGENT_ID", None)
                        api = GhApi("acme", "widget")
                        await api.pulls.merge(17, merge_method="merge")

                    # Subprocess fallback via RHO_AGENT_ID.
                    with patch.dict(
                        os.environ,
                        {"RHO_RUNTIME_DIR": directory, "RHO_AGENT_ID": "00envagent11"},
                        clear=False,
                    ):
                        await api.pulls.merge(17, merge_method="merge")

                    # Notebook _rho.current_agent() overrides env and tracks each call.
                    active = {"id": "00nbagent001"}

                    class FakeRho:
                        @staticmethod
                        def current_agent():
                            return active["id"]

                    with (
                        patch.dict(
                            os.environ,
                            {"RHO_RUNTIME_DIR": directory, "RHO_AGENT_ID": "00envagent11"},
                            clear=False,
                        ),
                        patch.dict(sys.modules, {"_rho": FakeRho}),
                    ):
                        await api.pulls.merge(17, merge_method="merge")
                        active["id"] = "00nbagent002"
                        await api.pulls.merge_async(17, merge_method="rebase", merge_action="merge_queue")
                        # Explicit caller header is preserved.
                        await api.pulls.get(17, headers_={"X-Rho-Agent": "00explicit99"})
                        # When current_agent() is None, falls back to RHO_AGENT_ID.
                        active["id"] = None
                        await api.pulls.get(17)
            finally:
                server.close()
                await server.wait_closed()

            self.assertEqual(
                seen,
                [
                    ("PUT", "/repos/acme/widget/pulls/17/merge", None),
                    ("PUT", "/repos/acme/widget/pulls/17/merge", "00envagent11"),
                    ("PUT", "/repos/acme/widget/pulls/17/merge", "00nbagent001"),
                    ("PUT", "/repos/acme/widget/pulls/17/merge-async", "00nbagent002"),
                    ("GET", "/repos/acme/widget/pulls/17", "00explicit99"),
                    ("GET", "/repos/acme/widget/pulls/17", "00envagent11"),
                ],
            )



if __name__ == "__main__":
    unittest.main()
