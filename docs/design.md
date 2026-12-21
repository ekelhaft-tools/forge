# FORGE rewrite: local first

## Alternatives and decision

1. Patch the previous resolver and parser. Low migration cost but keeps
   the unrelated evidence providers and separate CLI/MCP pathways.
2. Maintain a daemon and a cross-repository database. Fast warm queries,
   at the cost of installation, invalidation and a second authority.
3. Use one synchronous Rust binary and Git snapshots. The owner chose a
   standalone local rewrite. Start with option 3 and measure before caching.

## Source audit

Legacy plans use both plain `Status:` and bold `**Status**:` fields.
A session directory in one checkout does not
enumerate the other branches. Directory timestamps and filenames are not
approval or merge evidence. Existing plans contain additional statuses,
qualified file lists, non-numeric task IDs and differently cased sections.

## Implementation and verification

| Step | Scope | Check |
| --- | --- | --- |
| T1 | `Cargo.*`, `src/git.rs`, `src/legacy.rs`, `src/model.rs` | Safe bounded Git reads; import both dialects; validate tasks, paths, batches and DAG |
| T2 | `src/events.rs`, `src/session.rs` | Plan binding, deterministic replay, ownership, revision-specific review and verification |
| T3 | `src/main.rs`, `src/context.rs` | CLI, branch discovery, worktree inventory, compact text and JSON |
| T4 | `tests/`, `docs/`, `README.md`, `.opencode/commands/` | Exercise a complete disposable session, adversarial cases and read-only inventory |
| T5 | `src/migrate.rs`, `src/legacy.rs`, `src/model.rs`, `src/session.rs` | Preview a pinned legacy snapshot, preserve source data and create an unapproved successor |
| T6 | `src/install.rs`, `adapters/`, `.opencode/commands/` | Project and user adapter discovery, no-clobber writes, deterministic preflight |
| T7 | `tests/workflow.rs`, `docs/`, `README.md` | Verify migration and installation in disposable repositories and isolated home directories |
| T8 | `src/model.rs`, `src/migrate.rs`, `src/events.rs`, `src/context.rs`, `src/session.rs` | Keep an explicit external prerequisite visible and block publication during replay |
| T9 | `tests/workflow.rs`, `README.md` | Check held drafts across checkouts and stale approvals after the hold is lifted |
| T10 | `src/model.rs`, `src/legacy.rs`, `src/migrate.rs`, `src/events.rs`, `src/session.rs`, `src/evidence.rs` | Pinned prerequisites, test pairing, issue coverage, structured receipts and recoverable transitions |
| T11 | `src/main.rs`, `src/git.rs`, `src/placement.rs`, `src/operations.rs`, `src/context.rs`, `src/install.rs`, `Cargo.toml` | Shared read model for dispatch, handoff, reconciliation, reporting and explicit integration |
| T12 | `tests/workflow.rs`, `README.md`, `adapters/` | Exercise T10/T11 in disposable checkouts and inspect held drafts |
| T13 | `site/`, `tools/build-*`, `docs/release.md` | Cross-build pinned source, verify the release manifest, stage an offline-capable site |
| T14 | `tools/smoke.py`, `tools/check-site.py` | Check executables on available targets and verify layout, clipboard, links and downloads |
| T15 | `src/draft.rs`, `src/main.rs`, `src/session.rs`, `src/git.rs`, `Cargo.*` | Preview edits to unpublished native drafts, check digest and replace atomically |
| T16 | `tests/workflow.rs`, `tools/smoke.py` | Check stale writes, comment preservation, graph invariants, frozen plans and recoverable removal |
| T17 | `src/graph.rs`, `src/model.rs`, `src/events.rs`, `src/session.rs` | Protect claims across local dispatchers, bind delegation and acceptance to immutable inputs |
| T18 | `src/operations*`, `src/main.rs`, `src/draft.rs`, `src/context.rs` | Split ready work, project a bounded tree, select one shared wave and integrate verified child results |
| T19 | `tests/workflow.rs`, `tools/smoke.py` | Exercise T17–18 with isolated repositories, nested ownership, interruptions and stale evidence |
| T20 | `site/`, `tools/build-site.py`, `tools/check-site.py` | Deliver and verify the revision-bound agent changelog alongside the installer |
| T21 | `src/update.rs`, `src/main.rs`, `Cargo.*`, `site/update.txt` | Verify a release guide, running binary and optional download offline |
| T22 | `tests/workflow.rs`, `tools/smoke.py`, `tools/check-site.py` | Reject tampering, malformed metadata, wrong platforms and downgrades; check current binaries against staged guides |
| T23 | `src/operations/runner*`, `src/graph*`, `src/session.rs`, `src/git.rs` | Derive requests, drive deterministic transitions and validate replies against refreshed Git state |
| T24 | `tests/workflow/runner.rs`, `tools/smoke.py` | Exercise T23 with parallel replies, scoped edits, stale checks, conflicting merges, nested sessions and local protocol peers |
| T25 | `src/workflow*`, `src/legacy.rs`, `src/events.rs`, `src/operations*`, `src/graph*`, `src/session.rs` | Bind Markdown preparation, validation and ordered execution to the same recursive kernel |
| T26 | `tests/workflow/markdown.rs` | Exercise both modes, wave barriers, status replay, abort, scope, child evidence and PR handoff |
| T27 | `src/install.rs`, `adapters/`, `.opencode/commands/`, `site/` | Render one shared catalog into native harness formats |
| T28 | `tests/workflow.rs`, `tools/smoke.py` | Compare native prompts after argument normalization and check all project and user destinations |
| T29 | `src/operations/runner/checks.rs`, `src/operations/runner/hooks.rs` | Preview and execute selected committed Markdown fences with task-bound receipts |
| T30 | `tests/workflow/checks.rs`, `tests/workflow/markdown.rs` | Check exact bodies, skipped fixtures, shared state, failure propagation, drift and replay into execute |
| T31 | `src/workflow/artifacts.rs`, `src/workflow/validation.rs`, `src/workflow/audit.rs` | Manage Markdown drafts and pin supplementary documents to the validation verdict |
| T32 | `tests/workflow/markdown.rs`, `tools/smoke.py` | Verify CRUD, recovery, task scope, stale verdicts, reference reads and path boundaries |
| T33 | `src/install.rs`, `src/install/migration.rs`, `src/session.rs` | Request caller-led adapter migration on drift and publish snapshot-bound replies |
| T34 | `tests/workflow/install.rs`, `tools/smoke.py` | Verify mixed installs, native routing, stale replies and subsequent upgrades |
| T35 | `src/install.rs`, `src/install/migration.rs`, `src/migrate.rs` | Migrate Copilot prompts to project skills and inventory only Git trees |
| T36 | `tests/workflow.rs`, `tests/workflow/install.rs`, `tools/check-upgrade.py` | Check placeholder files, invalid directory IDs, both sides of a prompt upgrade and previous installers |

T1 precedes T2 and T3; both precede T4. T5 and T6 precede T7. T8 precedes T9.
T10 and T11 precede T12. Replay uses only the plan and events. Live Git
observations gate new operations; they never reinterpret historical events.
Dispatch uses a maximal disjoint set in plan order, not a maximum independent
set search. Preflight every destination before mutation; preserve partial
operations for explicit recovery. Only a pinned, authorized session integration
may merge. Git remains the authority for checkout and branch identity.
No imports rewrite history, run scripts or infer approval from prose.

## Execution protocol

`execute --apply` advances an approved plan. Preparation, validation and digest-bound approval are
separate commands, including for a delegated child. Each iteration derives a
transition or a request from committed state. Task request IDs bind the
specific checkout, plan, claim, submitted revision and evidence rather
than a global sequence number. Unrelated sibling transitions can arrive
in any order. The runner uses existing event types and the same scope,
gate, merge preview and child proof checks as the manual commands.

A clone-wide run lock prevents duplicate drivers. External calls run
outside the shorter writer lock. Rebuild the graph and revalidate the
packet before consuming a reply or recording a local check. Only an
explicit operator-supplied config can select check and ticket connector
argv. The harness invokes FORGE. At a semantic decision the CLI returns
packets and exits. The caller owns agent lifetimes, model selection,
concurrency and permissions. Single or batched replies go back into the
CLI; independent replies are consumed in plan order. No daemon is needed.

Cross-family review keeps that split. FORGE compares the family strings
that replies report or the committed mapping assigns, records them in
events and enforces the rule on replay. It never derives a family from a
model name. The `effort` hint selects nothing: FORGE carries it in packets
for the caller's routing.

## Verification environment

Run Rust checks, tests and builds on a Linux build host in a private
directory from a pinned Git archive. A workstation is a client for source
edits, read-only compatibility checks and runtime smoke tests of the
cross-built binaries.

## Markdown workflow coverage

| Phase | Rust | Harness and human |
| --- | --- | --- |
| Brainstorm and research | Record options, direction and code map without overwriting existing artifacts. | Elicit the decision, gather evidence and clarify unresolved questions. |
| Plan | Project Markdown into typed tasks, dependencies, exact files, tests and ordered batches. | Author descriptions, tests and acceptance criteria. |
| Validate | Persist findings, verdict and digests. Check warning acknowledgment and entry evidence. | Assess semantics, resolve findings and explicitly approve. |
| Execute | Enforce batch order, scoped edits, revision-bound checks, independent reviewer IDs and integration. | Assign roles, implement, review and resolve conflicts. |
| Status, diff and abort | Replay events, project Markdown status, compare the baseline and preserve aborted work. | Decide cleanup and submit the PR or explicit bypass. |
| Optional ticket support | Retain generic references as local data. | Select and configure the connector when requested. Repository-specific tracker policies stay in the repository. |

Preserve the target repository's phase artifacts and local adapter rules.
The portable defaults do not require a repository-specific workflow or a tracker.

## Recursive contracts

T17 precedes T18; T19 checks both. T20 and T21 precede T22. One shared
Git-common-dir writer lock guards the snapshot, wave selection and writes.
Replay consumes only typed events. Live reservations union committed claims
with pending dispatcher claims; descendant execution requires committed
parent links and active ancestors. Only the exact chain of enclosing tasks
is exempt from conflicts. Each link pins a plan digest, task and Git base.
Depth is bounded at 32. Gates reference immutable historical prerequisites;
they never assign ownership or expand the delegation tree.

Acceptance walks completed leaves, proving ancestry and final content in
integration order, with only validated session records exempt from task
scope. Nested proof reads use the accepted commit, not a moving branch.
Bottom-up BLAKE3 hashes cover each node's revision, plan, event tip and
ordered child hashes. Analytics substitute the child critical path for its
delegated node. Release downloads use SHA-256 for interoperability with
platform tooling. The installed CLI reads local bytes; the harness handles
transport, trust, installation and rollback.
