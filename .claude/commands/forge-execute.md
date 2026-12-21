---
description: Execute a validated FORGE session in this conversation
argument-hint: '<session-id>'
disable-model-invocation: true
---

Session: `$ARGUMENTS`. Accept one ID matching `[A-Za-z0-9][A-Za-z0-9_-]{0,95}`.
Load `forge-workflow` and follow `.forge/workflows/README.md` when present.
If the ID is missing, list sessions and ask which one. For a Markdown
session use the repository workflow, including its validation verdict,
warning acknowledgments and declared batch order. The CLI
is optional: preserve existing repository-managed sessions. For CLI-managed
sessions require committed, digest-bound approval. Never migrate implicitly.

Use `FORGE_BIN`, otherwise `forge` on PATH.
Check `forge validate SESSION --json`, then preview
`forge execute SESSION --recursive --json`. Require a committed, approved
plan. Never create or approve a plan during execution. For authorized work,
use `--apply --by ACTOR` with the established implementer ID. Keep any
trusted `--config` and the actor consistent on subsequent calls.

Dispatch returned requests in this harness. Give implementers their exact
checkout, branch, plan and research paths, verification criteria and file
scope. Wait for all parallel implementations before independent reviews.
For a verify request with `checks_file`, preview `forge checks SESSION
--task TASK --json` and follow the workflow skill's executable checks rules.
Reviewers inspect the submitted revisions without editing. Stop on drift,
scope violations or unresolved decisions. Never silently replan.
Return results with `--reply -` and their exact `request_id`. Continue to
completion or a blocker. Report conflicts, missing evidence or decisions
to the user. Use `forge report SESSION` and `forge diff SESSION` for
the PR handoff. Require a PR or draft against the default branch unless
the user explicitly requests a documented bypass.
