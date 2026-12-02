# ghapi workflow recipes

Use the client and approval rules in [the skill](../SKILL.md).

## PRs and comments

Create a PR with the repository's actual base branch:
```python
pr = await api.pulls.create(head="BRANCH", base="BASE",
                            title="TITLE", body="BODY", draft=True)
```
Use `draft=False` or omit it for a normal PR. Edit with
`await api.pulls.update(number, title=..., body=..., base=..., state=..., draft=False)`.
`draft=False` marks ready for review; `draft=True` converts to draft.
Mixed edits update PR fields first, then draft state, and return the refreshed PR.
These writes are not atomic: if the draft transition fails, other edits can remain.
For only draft state, `await api.pulls.set_draft(number, draft=True/False)` remains available.
`api.pulls.review_decision(number)` returns `.review_decision` (`NONE` when null).

```python
diff = await api.pulls.get(number, headers_={"Accept": "application/vnd.github.diff"})
# Use application/vnd.github.patch for a patch.
comments = await api.issues.list_comments(number)
reviews = await api.pulls.list_reviews(number)
inline = await api.pulls.list_review_comments(number)
```

Conversation comments use `issues.create_comment(number, body=...)` and
`issues.update_comment(comment_id, body=...)`. Inline replies use
`pulls.create_reply_for_review_comment(number, comment_id, body=...)`;
inline edits use `pulls.update_review_comment(comment_id, body=...)`.
Use `issues.update(number, labels=..., assignees=..., milestone=...)` for
issue/PR metadata. Reviewers use `pulls.request_reviewers` and
`pulls.remove_requested_reviewers`. Re-check existing posts before retrying
an uncertain write; Octo does not deduplicate them.

## Merge a PR

Wait for the project's required review approvals and checks. Read the current
PR and its review/CI status. If its head changed after review, resolve that
before proceeding. Without a `ship-it` lease, Octo refuses the merge with
`main push needs allow main pushes`; then ask the user to run `:ship-it` (see
the skill's Approval).
Pin the reviewed head to prevent a different revision from merging:
```python
result = await api.pulls.merge(number, sha=reviewed_head_sha, merge_method="squash")
```
Check `result.merged`; an HTTP response alone is not proof of a merge.

`pulls.merge` cannot use a merge queue. When the base branch requires one
(`pulls.merge` returns 405 "Changes must be made through the merge queue"),
add the PR to the queue under the same approval rules:
```python
result = await api.pulls.merge_async(number, sha=reviewed_head_sha,
                                     merge_action="merge_queue")
```
`merge_action="default"` queues when the branch has a queue and merges
directly otherwise. A `202` returns `status="pending"`; poll
`pulls.get_merge_async_result(number, result.details.uuid)` while pending.
`enqueued` means queued, not merged. Follow the queue with
`(await api.pulls.merge_queue_entry(number)).merge_queue_entry`: `None` when
not queued, else `.state` (`QUEUED`, `AWAITING_CHECKS`, `MERGEABLE`,
`UNMERGEABLE`, `LOCKED`), `.position`, `.enqueued_at`, and
`.estimated_time_to_merge` (seconds or `None`). An entry that disappears means
merged or dropped; confirm with `pulls.get(number).merged`.
Do not bypass repository rules or blindly retry a rejected/uncertain merge.

## CI, logs, and reruns

After a push, inspect the current head:
```python
status = await api.pr_status(number)
# Without a PR: await api.check_status(commit_sha)
```
Inspect both `.check_runs` and `.statuses`. Legacy `.state == "pending"`
does not imply pending check runs. Empty lists do not prove CI passed.
Poll active checks until completion and report failures or unresolved checks.

- Run/job discovery: `actions.list_workflow_runs_for_repo(head_sha=sha)` and
  `actions.list_jobs_for_workflow_run(run_id)`.
- Failure detail: `checks.get(check_run_id)` and `checks.list_annotations(check_run_id)`.
- Logs: `actions.download_job_logs_for_workflow_run(job_id)` returns text;
  `actions.download_workflow_run_logs(run_id)` returns ZIP bytes.
- Approved reruns: `actions.re_run_job_for_workflow_run(job_id)`,
  `actions.re_run_workflow_failed_jobs(run_id)`, or `actions.re_run_workflow(run_id)`.

## Workflow dispatch

Approved dispatches name the workflow by its file and a branch:
```python
await api.actions.create_workflow_dispatch(
    "release-edge.yml", ref="BRANCH", inputs={...}, return_run_details=True)
```
Octo dispatches only a workflow whose file on the default branch has the line
`# rho: agents may dispatch`, and only at a ref where that file is unchanged.
Refusals say which: unmarked on the default branch (ask the repository's
maintainers; do not add the line in your own PR to dispatch it), or changed on
your branch (dispatch from a branch whose workflow file matches the default
branch). Numeric workflow ids are refused. Find the run with
`actions.list_workflow_runs(workflow_id, branch=BRANCH)` or the returned run id.
